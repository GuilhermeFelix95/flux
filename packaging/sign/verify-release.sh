#!/usr/bin/env bash
# Verifica assinaturas GPG e SHA256SUMS de um diretório de release usando keyring isolado.
# Uso: packaging/sign/verify-release.sh <chave-publica.asc> <diretorio>
# O diretório deve conter apenas artefatos assinados, SHA256SUMS e os .asc.
set -euo pipefail

[[ "$#" -eq 2 ]] || { echo "uso: verify-release.sh <chave-publica.asc> <diretorio>" >&2; exit 2; }
pubkey="$(realpath "$1")"
dir="$(realpath "$2")"
[[ -f "$pubkey" ]] || { echo "chave pública inexistente: $pubkey" >&2; exit 1; }
[[ -d "$dir" ]] || { echo "diretório inexistente: $dir" >&2; exit 1; }
command -v gpg >/dev/null 2>&1 || { echo "gpg não encontrado" >&2; exit 1; }
for f in SHA256SUMS SHA256SUMS.asc; do
  [[ -f "$dir/$f" ]] || { echo "arquivo ausente: $dir/$f" >&2; exit 1; }
done

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export GNUPGHOME="$tmp/gnupg"
mkdir -m700 "$GNUPGHOME"
gpg --batch --quiet --import "$pubkey"

gpg --batch --verify "$dir/SHA256SUMS.asc" "$dir/SHA256SUMS"
(cd "$dir" && sha256sum -c SHA256SUMS)

shopt -s nullglob
for sig in "$dir"/*.asc; do
  base="${sig%.asc}"
  [[ "$base" == "$dir/SHA256SUMS" ]] && continue
  [[ -f "$base" ]] || { echo "assinatura sem arquivo correspondente: $sig" >&2; exit 1; }
  gpg --batch --verify "$sig" "$base"
done

for file in "$dir"/*; do
  [[ -f "$file" ]] || continue
  name="$(basename "$file")"
  case "$name" in
    *.asc|SHA256SUMS) continue ;;
  esac
  [[ -f "$file.asc" ]] || { echo "artefato sem assinatura: $name" >&2; exit 1; }
  awk -v n="$name" '$2 == n { found = 1 } END { exit !found }' "$dir/SHA256SUMS" \
    || { echo "artefato fora de SHA256SUMS: $name" >&2; exit 1; }
done
echo "release verificada: $dir"
