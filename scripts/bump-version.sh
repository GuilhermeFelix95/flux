#!/usr/bin/env bash
# Troca a versão do workspace e fecha a seção "Não lançado" do CHANGELOG.md.
# Depois: commit, PR, merge e a tag v<versão> no commit da main.
set -euo pipefail

new="${1:?uso: bump-version.sh <versão>, ex.: 0.0.5-beta}"
[[ "$new" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || { echo "versão inválida: $new" >&2; exit 1; }
cd "$(dirname "${BASH_SOURCE[0]}")/.."
old="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
grep -qx '## Não lançado' CHANGELOG.md || { echo "CHANGELOG.md sem '## Não lançado'" >&2; exit 1; }

sed -i "s/^version = \"$old\"$/version = \"$new\"/" Cargo.toml
sed -i "/path = \"\.\.\/flux-/s/version = \"$old\"/version = \"$new\"/" crates/*/Cargo.toml
sed -i "s/^## Não lançado$/## Não lançado\n\n## $new/" CHANGELOG.md
cargo update --quiet --workspace
scripts/release-notes.sh "$new"
