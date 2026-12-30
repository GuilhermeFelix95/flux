#!/usr/bin/env bash
# Verifica assinaturas, checksums e hashes dos .deb no pool de um repositório APT.
# Uso: packaging/apt/verify-repo.sh <repo> <chave-publica.asc|gpg> [suite]
set -euo pipefail

[[ "$#" -ge 2 && "$#" -le 3 ]] || { echo "uso: verify-repo.sh <repo> <chave-publica> [suite]" >&2; exit 2; }
repo="$(realpath "$1")"
pubkey="$(realpath "$2")"
[[ -d "$repo/dists" ]] || { echo "repositório inválido: $repo" >&2; exit 1; }
[[ -f "$pubkey" ]] || { echo "chave pública inexistente: $pubkey" >&2; exit 1; }
command -v gpg >/dev/null 2>&1 || { echo "gpg não encontrado" >&2; exit 1; }
command -v gpgv >/dev/null 2>&1 || { echo "gpgv não encontrado" >&2; exit 1; }

suite="${3:-}"
if [[ -z "$suite" ]]; then
  for rel in "$repo"/dists/*/Release; do
    [[ -f "$rel" ]] || continue
    suite="$(awk -F': ' '$1 == "Suite" { print $2; exit }' "$rel")"
    break
  done
fi
[[ -n "$suite" ]] || { echo "suite não identificada em dists/*/Release" >&2; exit 1; }
dists="$repo/dists/$suite"
for f in Release Release.gpg InRelease; do
  [[ -f "$dists/$f" ]] || { echo "arquivo ausente: $dists/$f" >&2; exit 1; }
done

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export GNUPGHOME="$tmp/gnupg"
mkdir -m700 "$GNUPGHOME"
gpg --batch --quiet --import "$pubkey"
gpg --batch --yes --export --output "$tmp/keyring.gpg"
[[ -s "$tmp/keyring.gpg" ]] || { echo "chave pública não exportou keyring" >&2; exit 1; }

gpgv --keyring "$tmp/keyring.gpg" "$dists/Release.gpg" "$dists/Release"
gpgv --keyring "$tmp/keyring.gpg" "$dists/InRelease"

awk 'BEGIN { on = 0 }
  /^SHA256:$/ { on = 1; next }
  /^[A-Za-z0-9-]+:/ { on = 0 }
  on && NF == 3 { print $1 "  " $3 }' "$dists/Release" \
  | (cd "$dists" && sha256sum -c -)

release_lists_sha256() {
  local rel="$1"
  awk -v p="$rel" '
    /^SHA256:$/ { on = 1; next }
    /^[A-Za-z0-9-]+:/ { on = 0 }
    on && NF == 3 && $3 == p { found = 1 }
    END { exit !found }
  ' "$dists/Release"
}

verify_pool_hashes() {
  local packages="$1" entries="$tmp/pool-entries"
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
    actual_sha="$(sha256sum -- "$path" | cut -d' ' -f1)"
    [[ "$actual_sha" == "$sha" ]] || {
      echo "SHA256 divergente no pool para $rel" >&2
      return 1
    }
  done < "$entries"
}

shopt -s nullglob
packages_files=("$dists"/*/binary-*/Packages)
[[ "${#packages_files[@]}" -gt 0 ]] || { echo "nenhum Packages encontrado em $dists" >&2; exit 1; }
for packages in "${packages_files[@]}"; do
  rel="${packages#"$dists"/}"
  release_lists_sha256 "$rel" || { echo "Release não referencia $rel" >&2; exit 1; }
  release_lists_sha256 "$rel.gz" || { echo "Release não referencia $rel.gz" >&2; exit 1; }
  verify_pool_hashes "$packages"
done

echo "repositório verificado: $suite"
