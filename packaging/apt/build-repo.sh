#!/usr/bin/env bash
# Monta/atualiza um repositório APT estático (pool + dists/<suite>) a partir de .deb.
# Uso: [FLUX_GPG_KEY=<chave>] packaging/apt/build-repo.sh [--unsigned] <repo> <pacote.deb>...
# Variáveis: FLUX_APT_SUITE (stable), FLUX_APT_COMPONENT (main), FLUX_APT_ORIGIN (Flux),
# FLUX_APT_LABEL (Flux ADE). Sem FLUX_GPG_KEY exige --unsigned. Não publica nada.
#
# Isolamento: cada suíte tem um componente só (tentar misturar componentes falha), e o
# Packages de cada arquitetura contém apenas os pacotes adicionados àquela suíte. Arquiteturas
# já presentes na suíte são preservadas ao adicionar outra. O pool é compartilhado entre
# suítes no layout Debian; os hashes dos .deb listados são conferidos contra os arquivos.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=packaging/sign/common.sh
source "$root/packaging/sign/common.sh"

unsigned=0
while [[ "${1:-}" == --* ]]; do
  case "$1" in
    --unsigned) unsigned=1; shift ;;
    -h|--help) echo "uso: build-repo.sh [--unsigned] <repo> <pacote.deb>..."; exit 0 ;;
    *) echo "opção desconhecida: $1" >&2; exit 2 ;;
  esac
done
[[ "$#" -ge 2 ]] || { echo "uso: build-repo.sh [--unsigned] <repo> <pacote.deb>..." >&2; exit 2; }

repo="$(realpath -m "$1")"; shift
suite="${FLUX_APT_SUITE:-stable}"
component="${FLUX_APT_COMPONENT:-main}"
origin="${FLUX_APT_ORIGIN:-Flux}"
label="${FLUX_APT_LABEL:-Flux ADE}"
[[ "$suite" =~ ^[a-z0-9][a-z0-9._-]*$ ]] || { echo "suite inválida: $suite" >&2; exit 1; }
[[ "$component" =~ ^[a-z0-9][a-z0-9._-]*$ ]] || { echo "componente inválido: $component" >&2; exit 1; }

if [[ "$unsigned" -eq 0 ]]; then
  flux_gpg_require_key
else
  [[ -z "${FLUX_GPG_KEY:-}" ]] || echo "aviso: --unsigned ignora FLUX_GPG_KEY" >&2
fi

command -v dpkg-deb >/dev/null 2>&1 || { echo "dpkg-deb não encontrado" >&2; exit 1; }
command -v dpkg-scanpackages >/dev/null 2>&1 || { echo "dpkg-scanpackages não encontrado (dpkg-dev)" >&2; exit 1; }
for tool in md5sum sha1sum sha256sum sha512sum gzip; do
  command -v "$tool" >/dev/null 2>&1 || { echo "$tool não encontrado" >&2; exit 1; }
done

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

sha256_of() { sha256sum -- "$1" | cut -d' ' -f1; }

# Confere existência, tamanho e SHA256 de cada .deb listado em um Packages.
verify_packages_hashes() {
  local packages="$1"
  local entries="$work/pkg-entries"
  awk '
    function flush() {
      if (rel != "") printf "%s\t%s\t%s\n", rel, size, sha
      rel = ""; size = ""; sha = ""
    }
    /^$/ { flush(); next }
    $1 == "Filename:" { rel = $2 }
    $1 == "Size:" { size = $2 }
    $1 == "SHA256:" { sha = $2 }
    END { flush() }
  ' "$packages" > "$entries"
  local rel size sha path actual_size actual_sha
  while IFS=$'\t' read -r rel size sha; do
    [[ -n "$rel" ]] || continue
    [[ "$rel" == pool/* ]] || { echo "Filename fora de pool/: $rel" >&2; return 1; }
    path="$repo/$rel"
    [[ -f "$path" ]] || { echo "pacote listado ausente no pool: $rel" >&2; return 1; }
    actual_size="$(stat -c '%s' "$path")"
    [[ "$actual_size" == "$size" ]] || {
      echo "tamanho divergente no pool para $rel (Packages: $size, disco: $actual_size)" >&2
      return 1
    }
    actual_sha="$(sha256_of "$path")"
    [[ "$actual_sha" == "$sha" ]] || {
      echo "SHA256 divergente no pool para $rel" >&2
      return 1
    }
  done < "$entries"
}

# Mantém apenas stanzas cujo Filename está na lista de pacotes da suíte.
filter_packages() {
  local src="$1" allowed="$2" out="$3"
  awk -v allowed="$allowed" '
    BEGIN {
      while ((getline line < allowed) > 0) keep[line] = 1
      close(allowed)
    }
    function flush() {
      if (rel != "" && (rel in keep)) printf "%s\n", buf
      buf = ""; rel = ""
    }
    /^$/ { flush(); next }
    {
      if ($1 == "Filename:") rel = $2
      buf = buf $0 "\n"
    }
    END { flush() }
  ' "$src" > "$out"
}

dists="$repo/dists/$suite"

# Um componente por suíte: evita Release com Components incompleto ou sobrescrito.
if [[ -d "$dists" ]]; then
  for entry in "$dists"/*; do
    [[ -d "$entry" ]] || continue
    existing_component="${entry##*/}"
    if [[ "$existing_component" != "$component" ]]; then
      echo "suite '$suite' já contém o componente '$existing_component'; use outro suite ou o mesmo componente '$existing_component'" >&2
      exit 1
    fi
  done
fi

declare -A arches=()
: > "$work/existing-allowed"
: > "$work/new-allowed"

# Confere os pacotes já publicados nessa suíte/componente antes de mexer no pool.
if [[ -d "$dists/$component" ]]; then
  for packages in "$dists/$component"/binary-*/Packages; do
    [[ -f "$packages" ]] || continue
    verify_packages_hashes "$packages"
    awk '$1 == "Filename:" { print $2 }' "$packages" >> "$work/existing-allowed"
  done
  for entry in "$dists/$component"/binary-*; do
    [[ -d "$entry" ]] || continue
    arch="${entry##*/binary-}"
    [[ "$arch" =~ ^[a-z0-9][a-z0-9-]*$ ]] || { echo "diretório de arquitetura inválido: $entry" >&2; exit 1; }
    arches[$arch]=1
  done
fi

for deb in "$@"; do
  [[ -f "$deb" ]] || { echo "pacote inexistente: $deb" >&2; exit 1; }
  pkg="$(dpkg-deb -f "$deb" Package)"
  arch="$(dpkg-deb -f "$deb" Architecture)"
  [[ "$pkg" =~ ^[a-z0-9][a-z0-9+.-]*$ ]] || { echo "Package inválido em $deb: '$pkg'" >&2; exit 1; }
  [[ "$arch" =~ ^[a-z0-9][a-z0-9-]*$ ]] || { echo "Architecture inválida em $deb: '$arch'" >&2; exit 1; }
  [[ "$arch" != "all" ]] || { echo "pacote Architecture: all não suportado neste gerador: $deb" >&2; exit 1; }
  name="$(basename "$deb")"
  [[ "$name" == *.deb ]] || { echo "arquivo sem extensão .deb: $deb" >&2; exit 1; }
  pool_rel="pool/$component/${pkg:0:1}/$pkg/$name"
  sha="$(sha256_of "$deb")"
  dest="$repo/$pool_rel"
  if [[ -e "$dest" ]]; then
    dest_sha="$(sha256_of "$dest")"
    [[ "$dest_sha" == "$sha" ]] || {
      echo "conflito no pool: $pool_rel já existe com conteúdo diferente" >&2
      exit 1
    }
  else
    install -Dm644 "$deb" "$dest"
  fi
  [[ "$(sha256_of "$dest")" == "$sha" ]] || {
    echo "falha ao copiar $deb para $dest (SHA256 não confere)" >&2
    exit 1
  }
  printf '%s\n' "$pool_rel" >> "$work/new-allowed"
  arches[$arch]=1
done

sort -u "$work/existing-allowed" "$work/new-allowed" > "$work/allowed"
[[ -s "$work/allowed" ]] || { echo "nenhum pacote informado" >&2; exit 1; }
mapfile -t arch_list < <(printf '%s\n' "${!arches[@]}" | LC_ALL=C sort)

dists="$repo/dists/$suite"
files=()
: > "$work/listed"
for arch in "${arch_list[@]}"; do
  bin_dir="$dists/$component/binary-$arch"
  mkdir -p "$bin_dir"
  raw="$work/raw-$arch"
  packages="$bin_dir/Packages"
  (cd "$repo" && dpkg-scanpackages --multiversion --arch "$arch" "pool/$component" /dev/null) > "$raw"
  filter_packages "$raw" "$work/allowed" "$packages"
  [[ -s "$packages" ]] || {
    echo "Packages vazio para $component/$arch (nenhum .deb da suíte $suite nessa arquitetura)" >&2
    exit 1
  }
  verify_packages_hashes "$packages"
  gzip -9n -c "$packages" > "$bin_dir/Packages.gz"
  files+=("$component/binary-$arch/Packages" "$component/binary-$arch/Packages.gz")
  awk '$1 == "Filename:" { print $2 }' "$packages" >> "$work/listed"
done

sort -u "$work/listed" -o "$work/listed"
if ! diff -u "$work/allowed" "$work/listed" > "$work/inventory.diff"; then
  echo "inventário de pacotes da suíte '$suite' diverge do pool:" >&2
  cat "$work/inventory.diff" >&2
  exit 1
fi

if [[ -n "${SOURCE_DATE_EPOCH:-}" ]]; then
  release_date="$(LC_ALL=C date -Ru -d "@$SOURCE_DATE_EPOCH")"
else
  release_date="$(LC_ALL=C date -Ru)"
fi

release="$dists/Release"
{
  printf 'Origin: %s\n' "$origin"
  printf 'Label: %s\n' "$label"
  printf 'Suite: %s\n' "$suite"
  printf 'Codename: %s\n' "$suite"
  printf 'Architectures: %s\n' "${arch_list[*]}"
  printf 'Components: %s\n' "$component"
  printf 'Description: %s\n' "$label"
  printf 'Date: %s\n' "$release_date"
  for algo in MD5Sum SHA1 SHA256 SHA512; do
    printf '%s:\n' "$algo"
    for rel in "${files[@]}"; do
      case "$algo" in
        MD5Sum) hash="$(md5sum "$dists/$rel" | cut -d' ' -f1)" ;;
        SHA1) hash="$(sha1sum "$dists/$rel" | cut -d' ' -f1)" ;;
        SHA256) hash="$(sha256sum "$dists/$rel" | cut -d' ' -f1)" ;;
        SHA512) hash="$(sha512sum "$dists/$rel" | cut -d' ' -f1)" ;;
      esac
      size="$(stat -c '%s' "$dists/$rel")"
      printf ' %s %8s %s\n' "$hash" "$size" "$rel"
    done
  done
} > "$release"

# Remove assinaturas antigas antes de assinar de novo.
rm -f "$dists/Release.gpg" "$dists/InRelease"
if [[ "$unsigned" -eq 0 ]]; then
  flux_gpg_detach "$release" "$dists/Release.gpg"
  flux_gpg_clearsign "$release" "$dists/InRelease"
else
  echo "aviso: repositório gerado sem assinatura (--unsigned)" >&2
fi
echo "$repo"
