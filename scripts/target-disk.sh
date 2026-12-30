#!/usr/bin/env bash
# Mede o target Cargo e confere o teto de 30 GB decimais (30.000.000.000 bytes) da spec 00.
# Uso: scripts/target-disk.sh [--target-dir DIR] [--limit-gb N] [--check]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
limit_gb="${FLUX_TARGET_LIMIT_GB:-30}"
check=0

usage() {
  cat <<'EOF'
Uso: scripts/target-disk.sh [opções]

Mede o uso de disco do target Cargo, separa por perfil, build/ e incremental/
e compara com o teto de 30 GB decimais da spec 00.

Opções:
  --target-dir DIR   Diretório medido (padrão: CARGO_TARGET_DIR ou ./target)
  --limit-gb N       Teto em GB decimais (padrão: FLUX_TARGET_LIMIT_GB ou 30)
  --check            Sai com código 1 se o total passar do teto
  -h, --help         Mostra esta ajuda
EOF
}

while (($#)); do
  case "$1" in
    --target-dir)
      [[ $# -ge 2 ]] || { echo "falta valor para --target-dir" >&2; exit 2; }
      target_dir="$2"; shift 2 ;;
    --limit-gb)
      [[ $# -ge 2 ]] || { echo "falta valor para --limit-gb" >&2; exit 2; }
      limit_gb="$2"; shift 2 ;;
    --check) check=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "opção desconhecida: $1" >&2; usage >&2; exit 2 ;;
  esac
done

[[ "$limit_gb" =~ ^[0-9]+([.][0-9]+)?$ ]] || { echo "limite inválido: $limit_gb" >&2; exit 2; }
[[ -d "$target_dir" ]] || { echo "target inexistente: $target_dir" >&2; exit 2; }

human_bytes() {
  awk -v b="$1" 'BEGIN {
    split("B kB MB GB TB", u); v = b; i = 1
    while (v >= 1000 && i < 5) { v /= 1000; i++ }
    printf "%.2f %s", v, u[i]
  }'
}

size_bytes() {
  local kb
  kb="$(du -sk -- "$1" | awk '{print $1}')"
  echo $((kb * 1024))
}

total_bytes="$(size_bytes "$target_dir")"
limit_bytes="$(awk -v gb="$limit_gb" 'BEGIN { printf "%.0f", gb * 1000000000 }')"
percent="$(awk -v t="$total_bytes" -v l="$limit_bytes" 'BEGIN { printf "%.1f", (l > 0) ? 100 * t / l : 0 }')"
over="$(awk -v t="$total_bytes" -v l="$limit_bytes" 'BEGIN { print (t > l) ? 1 : 0 }')"
simulate_from_bytes="$(awk 'BEGIN { printf "%.0f", 25 * 1000000000 }')"
should_simulate="$(awk -v t="$total_bytes" -v s="$simulate_from_bytes" 'BEGIN { print (t >= s) ? 1 : 0 }')"

shopt -s nullglob
profile_dirs=()
for d in "$target_dir"/*; do
  d="${d%/}"
  if [[ -L "$d" || ! -d "$d" ]]; then continue; fi
  if [[ -d "$d/build" || -d "$d/incremental" ]]; then profile_dirs+=("$d"); fi
  for sub in "$d"/*; do
    sub="${sub%/}"
    if [[ -L "$sub" || ! -d "$sub" ]]; then continue; fi
    if [[ -d "$sub/build" || -d "$sub/incremental" ]]; then profile_dirs+=("$sub"); fi
  done
done

echo "Target Cargo: $target_dir"
printf 'Tamanho total: %s (%s bytes)\n' "$(human_bytes "$total_bytes")" "$total_bytes"
printf 'Teto (spec 00): %s GB decimais (%s bytes; %s%% usado)\n' \
  "$limit_gb" "$limit_bytes" "$percent"

if ((${#profile_dirs[@]})); then
  echo
  echo "Por perfil:"
  for p in "${profile_dirs[@]}"; do
    p_b="$(size_bytes "$p")"
    build_b=0 incr_b=0
    if [[ -d "$p/build" ]]; then build_b="$(size_bytes "$p/build")"; fi
    if [[ -d "$p/incremental" ]]; then incr_b="$(size_bytes "$p/incremental")"; fi
    printf '  %-24s %12s  build=%s  incremental=%s\n' \
      "${p#"$target_dir"/}" "$(human_bytes "$p_b")" "$(human_bytes "$build_b")" "$(human_bytes "$incr_b")"
  done

  echo
  echo "Maiores pacotes em build/:"
  top=()
  while IFS= read -r line; do
    if [[ -n "$line" ]]; then top+=("$line"); fi
  done < <(
    for p in "${profile_dirs[@]}"; do
      [[ -d "$p/build" ]] || continue
      for pkg in "$p"/build/*; do
        [[ -d "$pkg" ]] || continue
        du -sk -- "$pkg"
      done
    done | sort -rn | head -5 || true
  )
  if ((${#top[@]})); then
    for line in "${top[@]}"; do
      kb="${line%%[[:space:]]*}"
      path="${line#*[[:space:]]}"
      printf '  %12s  %s\n' "$(human_bytes $((kb * 1024)))" "${path#"$target_dir"/}"
    done
  else
    echo "  (nenhum)"
  fi
else
  echo
  echo "(sem diretórios build/ ou incremental/ no target)"
fi

echo
if [[ "$over" == 1 ]]; then
  echo "ACIMA DO TETO de ${limit_gb} GB decimais: simule com scripts/target-prune.sh antes de aplicar (--apply)."
  if ((check)); then exit 1; fi
elif [[ "$should_simulate" == 1 ]]; then
  echo "Dentro do teto de ${limit_gb} GB decimais, mas a partir de 25 GB recomenda-se simular com scripts/target-prune.sh antes de aplicar (--apply)."
  if ((check)); then exit 0; fi
else
  echo "Dentro do teto de ${limit_gb} GB decimais."
  if ((check)); then exit 0; fi
fi
