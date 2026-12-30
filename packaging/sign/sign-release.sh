#!/usr/bin/env bash
# Assina artefatos de uma release (detached .asc), gera SHA256SUMS e assina o índice.
# Uso: FLUX_GPG_KEY=<fingerprint> packaging/sign/sign-release.sh <arquivo>...
# Todos os arquivos precisam estar no mesmo diretório. Não publica nada.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=packaging/sign/common.sh
source "$root/packaging/sign/common.sh"

[[ "$#" -ge 1 ]] || { echo "uso: FLUX_GPG_KEY=<chave> sign-release.sh <arquivo>..." >&2; exit 2; }
flux_gpg_require_key

dir="$(cd "$(dirname "$1")" && pwd)"
names=()
declare -A seen=()
for file in "$@"; do
  [[ -f "$file" ]] || { echo "arquivo inexistente: $file" >&2; exit 1; }
  fdir="$(cd "$(dirname "$file")" && pwd)"
  [[ "$fdir" == "$dir" ]] || { echo "todos os arquivos devem estar em $dir: $file" >&2; exit 1; }
  name="$(basename "$file")"
  case "$name" in
    *.asc|SHA256SUMS) echo "não assine saída/índice como entrada: $name" >&2; exit 1 ;;
  esac
  [[ -z "${seen[$name]:-}" ]] || { echo "nome repetido: $name" >&2; exit 1; }
  seen[$name]=1
  names+=("$name")
done

tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT
(
  cd "$dir"
  printf '%s\n' "${names[@]}" | LC_ALL=C sort | while IFS= read -r name; do
    sha256sum -- "$name"
  done > "$tmp"
)
mv "$tmp" "$dir/SHA256SUMS"
chmod 644 "$dir/SHA256SUMS"
trap - EXIT

flux_gpg_detach "$dir/SHA256SUMS" "$dir/SHA256SUMS.asc"
for name in "${names[@]}"; do
  flux_gpg_detach "$dir/$name" "$dir/$name.asc"
done
echo "assinado em $dir: ${#names[@]} artefato(s) + SHA256SUMS"
