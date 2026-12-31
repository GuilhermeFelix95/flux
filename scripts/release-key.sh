#!/usr/bin/env bash
# Cria a chave que assina as releases. Rode uma vez, no seu computador.
# A privada vai para o segredo do GitHub e para o arquivo que você indicar (guarde fora do repositório);
# a pública fica em packaging/release-key.pub, para commitar.
set -euo pipefail
backup="${1:?uso: scripts/release-key.sh /caminho/seguro/flux-release.pem}"
root="$(cd "$(dirname "$0")/.." && pwd)"
test ! -e "$backup" || { echo "já existe: $backup"; exit 1; }
case "$(realpath -m "$backup")" in "$root"/*) echo "guarde a chave fora do repositório"; exit 1 ;; esac
(umask 077; openssl genpkey -algorithm ed25519 -out "$backup")
gh secret set RELEASE_SIGNING_KEY < "$backup"
openssl pkey -in "$backup" -pubout -outform DER | tail -c 32 | base64 -w0 > "$root/packaging/release-key.pub"
echo >> "$root/packaging/release-key.pub"
echo "pronto: commite packaging/release-key.pub e guarde $backup em lugar seguro"
