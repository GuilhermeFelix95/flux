#!/usr/bin/env bash
# Imprime a seção do CHANGELOG.md da versão pedida; falha se ela não existir.
set -euo pipefail

version="${1:?uso: release-notes.sh <versão>}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
notes="$(awk -v title="## $version" '$0 == title { on = 1; next } /^## / { on = 0 } on' "$root/CHANGELOG.md")"
[ -n "${notes//[[:space:]]/}" ] || { echo "CHANGELOG.md sem a seção ## $version" >&2; exit 1; }
printf '%s\n' "$notes"
