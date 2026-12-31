#!/usr/bin/env bash
# Assina os pacotes com a chave em $KEY e confere contra packaging/release-key.pub.
# Sem chave pública no repositório, não faz nada: a release sai sem assinatura.
set -euo pipefail
public="$(dirname "$0")/../packaging/release-key.pub"
if ! grep -q . "$public"; then
  echo "sem chave pública: release sem assinatura"
  exit 0
fi
test -n "${KEY:-}" || { echo "falta o segredo RELEASE_SIGNING_KEY"; exit 1; }
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
(umask 077; printf '%s\n' "$KEY" > "$tmp/key.pem")
# Cabeçalho DER de uma chave pública Ed25519, seguido dos 32 bytes dela.
{ printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; base64 -d "$public"; } > "$tmp/pub.der"
for file in "$@"; do
  openssl pkeyutl -sign -rawin -inkey "$tmp/key.pem" -in "$file" -out "$file.sig"
  openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$tmp/pub.der" -in "$file" -sigfile "$file.sig"
done
