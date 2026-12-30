#!/usr/bin/env bash
# Poda unidades antigas do build-dir Cargo (layout >= 1.100).
# Dry-run por padrão; --apply remove. Só toca hashes válidos em perfis Cargo.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
keep=3
apply=0
verbose=0
profile_filter="debug"

markers=(.cargo-lock .cargo-build-lock .cargo-artifact-lock)
build_hash_re='^[0-9a-f]{16}$'
incr_name_re='^(.+)-([0-9a-z]{13})$'
name_re='^[A-Za-z0-9_][A-Za-z0-9_-]*$'
pkg_re='^(flux-(app|cli|client|daemon|protocol)|luna-.+)$'

usage() {
  cat <<'EOF'
Uso: scripts/target-prune.sh [opções]

Remove de target/<perfil>/{build,incremental} apenas hashes Cargo válidos que
não são a(s) N entrada(s) mais recente(s) de cada unidade/crate. Em build/ poda
só flux-{app,cli,client,daemon,protocol} e luna-*; dependências são preservadas.
Exige perfil com marcador Cargo e flock exclusivo mantido em todos os locks
durante a poda. Por padrão simula debug; --apply remove.

Opções:
  --target-dir DIR   Target Cargo (padrão: CARGO_TARGET_DIR ou ./target)
  --keep N           Entradas recentes a manter por unidade/crate (padrão: 3)
  --profile NOME     Podar só um perfil (padrão: debug; use release para release)
  --apply            Remove de verdade
  --verbose          Lista candidatos
  -h, --help         Mostra esta ajuda
EOF
}

die() { echo "$*" >&2; exit 1; }

while (($#)); do
  case "$1" in
    --target-dir)
      [[ $# -ge 2 ]] || die "falta valor para --target-dir"
      target_dir="$2"; shift 2 ;;
    --keep)
      [[ $# -ge 2 ]] || die "falta valor para --keep"
      keep="$2"; shift 2 ;;
    --profile)
      [[ $# -ge 2 ]] || die "falta valor para --profile"
      profile_filter="$2"; shift 2 ;;
    --apply) apply=1; shift ;;
    --verbose) verbose=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "opção desconhecida: $1" ;;
  esac
done

[[ "$keep" =~ ^[1-9][0-9]*$ ]] || die "--keep precisa ser inteiro >= 1"
[[ -d "$target_dir" ]] || die "target inexistente: $target_dir"
command -v flock >/dev/null || die "flock é obrigatório"

check_no_symlink_path() {
  local path="${1%/}" prefix part
  local IFS=/
  if [[ "$path" == /* ]]; then prefix=""; else prefix="."; fi
  for part in $path; do
    [[ -n "$part" && "$part" != "." ]] || continue
    if [[ -z "$prefix" ]]; then prefix="/$part"; else prefix="$prefix/$part"; fi
    if [[ -L "$prefix" ]]; then die "symlink recusado: $prefix"; fi
  done
}
check_no_symlink_path "$target_dir"

human_kb() {
  awk -v kb="$1" 'BEGIN {
    split("KiB MiB GiB TiB", u); v = kb; i = 1
    while (v >= 1024 && i < 4) { v /= 1024; i++ }
    printf "%.2f %s", v, u[i]
  }'
}

has_marker() {
  local d="$1" m
  for m in "${markers[@]}"; do
    if [[ -f "$d/$m" && ! -L "$d/$m" ]]; then return 0; fi
  done
  return 1
}

# Perfis: target/<perfil> ou target/<triple>/<perfil>, ambos com marcador Cargo.
profile_dirs=()
shopt -s nullglob
for d in "$target_dir"/*; do
  if [[ -L "$d" || ! -d "$d" ]]; then continue; fi
  if has_marker "$d"; then profile_dirs+=("$d"); fi
  for sub in "$d"/*; do
    if [[ -L "$sub" || ! -d "$sub" ]]; then continue; fi
    if has_marker "$sub"; then profile_dirs+=("$sub"); fi
  done
done

selected=()
for p in "${profile_dirs[@]}"; do
  if [[ -n "$profile_filter" && "${p##*/}" != "$profile_filter" ]]; then
    continue
  fi
  selected+=("$p")
done
((${#selected[@]})) || die "nenhum perfil Cargo com marcador em $target_dir"
profile_dirs=("${selected[@]}")

# Trava todos os locks antes de qualquer leitura/remoção e mantém os FDs abertos.
lock_fds=()
for p in "${profile_dirs[@]}"; do
  locked=0
  for m in "${markers[@]}"; do
    f="$p/$m"
    [[ -f "$f" && ! -L "$f" ]] || continue
    exec {fd}<"$f"
    if ! flock -n "$fd"; then
      exec {fd}<&-
      die "Cargo em execução em $p ($m travado)"
    fi
    lock_fds+=("$fd")
    locked=1
  done
  ((locked)) || die "perfil sem marcador Cargo: $p"
done

removed=0
removed_kb=0
build_n=0 build_kb=0
incr_n=0 incr_kb=0

entry_mtime() {
  local entry="$1" m
  m="$(find "$entry" -type f -printf '%T@\n' 2>/dev/null | awk '
    BEGIN { m = "" }
    m == "" || $1 > m { m = $1 }
    END { print m }')"
  [[ -n "$m" ]] || m="$(stat -c '%Y' -- "$entry")"
  printf '%s' "$m"
}

consider() {
  local kind="$1" parent="$2" name="$3"
  if [[ "$kind" == build ]]; then
    [[ "$name" =~ $build_hash_re ]] || return 0
  else
    [[ "$name" =~ $incr_name_re ]] || return 0
  fi
  local entry="$parent/$name"
  [[ -d "$entry" && ! -L "$entry" ]] || return 0
  local kb
  kb="$(du -sk -- "$entry" | awk '{print $1}')"
  if ((apply)); then rm -rf -- "$entry"; fi
  removed=$((removed + 1))
  removed_kb=$((removed_kb + kb))
  if [[ "$kind" == build ]]; then
    build_n=$((build_n + 1)); build_kb=$((build_kb + kb))
  else
    incr_n=$((incr_n + 1)); incr_kb=$((incr_kb + kb))
  fi
  if ((verbose)); then
    if ((apply)); then
      printf 'removido [%s]: %s (%s)\n' "$kind" "${entry#"$target_dir"/}" "$(human_kb "$kb")"
    else
      printf 'seria removido [%s]: %s (%s)\n' "$kind" "${entry#"$target_dir"/}" "$(human_kb "$kb")"
    fi
  fi
}

for p in "${profile_dirs[@]}"; do
  for kind in build incremental; do
    base="$p/$kind"
    [[ -e "$base" || -L "$base" ]] || continue
    if [[ -L "$base" ]]; then die "symlink recusado: $base"; fi
    [[ -d "$base" ]] || continue

    declare -A groups=()
    if [[ "$kind" == build ]]; then
      for pkg_path in "$base"/*; do
        if [[ -L "$pkg_path" ]]; then die "symlink recusado: $pkg_path"; fi
        [[ -d "$pkg_path" ]] || continue
        pkg="${pkg_path##*/}"
        [[ "$pkg" =~ $name_re ]] || continue
        [[ "$pkg" =~ $pkg_re ]] || continue
        groups=()
        while IFS=$'\t' read -r type mtime name; do
          if [[ "$type" == l ]]; then die "symlink recusado: $pkg_path/$name"; fi
          [[ "$type" == d ]] || continue
          [[ "$name" =~ $build_hash_re ]] || continue
          unit=""
          for json in "$pkg_path/$name"/fingerprint/*.json; do
            unit="${json##*/}"; unit="${unit%.json}"; break
          done
          [[ -n "$unit" ]] || unit="_desconhecido_${name}"
          mtime="$(entry_mtime "$pkg_path/$name")"
          groups["$unit"]+="${mtime}"$'\t'"${name}"$'\n'
        done < <(find "$pkg_path" -mindepth 1 -maxdepth 1 \
          \( -type d -printf 'd\t%T@\t%f\n' -o -type l -printf 'l\t0\t%f\n' \))

        for unit in "${!groups[@]}"; do
          idx=0
          while IFS=$'\t' read -r mtime name; do
            [[ -n "$name" ]] || continue
            idx=$((idx + 1))
            if ((idx <= keep)); then continue; fi
            consider build "$pkg_path" "$name"
          done < <(printf '%s' "${groups[$unit]}" | sort -rn)
        done
      done
    else
      while IFS=$'\t' read -r type mtime name; do
        if [[ "$type" == l ]]; then die "symlink recusado: $base/$name"; fi
        [[ "$type" == d ]] || continue
        [[ "$name" =~ $incr_name_re ]] || continue
        crate="${BASH_REMATCH[1]}"
        [[ "$crate" =~ $name_re ]] || continue
        groups["$crate"]+="${mtime}"$'\t'"${name}"$'\n'
      done < <(find "$base" -mindepth 1 -maxdepth 1 \
        \( -type d -printf 'd\t%T@\t%f\n' -o -type l -printf 'l\t0\t%f\n' \))

      for crate in "${!groups[@]}"; do
        idx=0
        while IFS=$'\t' read -r mtime name; do
          [[ -n "$name" ]] || continue
          idx=$((idx + 1))
          if ((idx <= keep)); then continue; fi
          consider incremental "$base" "$name"
        done < <(printf '%s' "${groups[$crate]}" | sort -rn)
      done
    fi
    unset groups
  done
done

echo "Target Cargo: $target_dir"
printf 'Perfis: %s\n' "${profile_dirs[*]#"$target_dir"/}"
if ((apply)); then
  printf 'Removidas %d entradas (%s): build=%d (%s), incremental=%d (%s)\n' \
    "$removed" "$(human_kb "$removed_kb")" "$build_n" "$(human_kb "$build_kb")" \
    "$incr_n" "$(human_kb "$incr_kb")"
else
  printf 'Dry-run: %d entradas seriam removidas (%s): build=%d (%s), incremental=%d (%s)\n' \
    "$removed" "$(human_kb "$removed_kb")" "$build_n" "$(human_kb "$build_kb")" \
    "$incr_n" "$(human_kb "$incr_kb")"
  echo "Nada foi apagado. Rode com --apply para remover."
fi
