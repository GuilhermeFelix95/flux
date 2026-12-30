#!/usr/bin/env bash
# Gera dist/flux-ade_<versão>_<arch>.dmg em macOS com Flux.app e atalho /Applications.
# Requer macOS (hdiutil/codesign/sips/iconutil) e Rust. Nunca publica nem envia notarização
# sem FLUX_NOTARY_PROFILE. Variáveis:
#   FLUX_MACOS_SIGN_IDENTITY  identidade "Developer ID Application: ..." (omitida = ad-hoc)
#   FLUX_NOTARY_PROFILE       perfil do keychain para xcrun notarytool (opcional)
set -euo pipefail

[[ "$(uname -s)" == "Darwin" ]] || { echo "build-dmg.sh exige macOS (hdiutil/codesign)" >&2; exit 1; }
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
umask 022

no_build=0
case "${1:-}" in
  --no-build) no_build=1 ;;
  "") ;;
  -h|--help) echo "uso: build-dmg.sh [--no-build]"; exit 0 ;;
  *) echo "opção desconhecida: $1" >&2; exit 2 ;;
esac

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
[[ -n "$version" ]] || { echo "versão ausente em Cargo.toml" >&2; exit 1; }
case "$(uname -m)" in
  arm64) arch=arm64 ;;
  x86_64) arch=x86_64 ;;
  *) echo "arquitetura sem mapeamento macOS: $(uname -m)" >&2; exit 1 ;;
esac
target="${CARGO_TARGET_DIR:-$root/target}"

if [[ "$no_build" -eq 0 ]]; then
  cargo build --release --locked -p flux-app -p flux-daemon -p flux-cli
fi
for bin in flux-app flux-daemon flux; do
  [[ -x "$target/release/$bin" ]] || { echo "binário ausente: $target/release/$bin" >&2; exit 1; }
done

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
"$root/packaging/macos/make-icns.sh" "$work/flux.icns"
"$root/packaging/macos/bundle.sh" \
  --bin-dir "$target/release" --version "$version" --icns "$work/flux.icns" --out "$work/Flux.app"

identity="${FLUX_MACOS_SIGN_IDENTITY:-}"
if [[ -n "$identity" ]]; then
  for bin in flux-app flux-daemon flux; do
    codesign --force --options runtime --timestamp --sign "$identity" "$work/Flux.app/Contents/MacOS/$bin"
  done
  codesign --force --options runtime --timestamp --sign "$identity" "$work/Flux.app"
else
  echo "aviso: FLUX_MACOS_SIGN_IDENTITY não definida; usando assinatura ad-hoc (não distribuir)" >&2
  for bin in flux-app flux-daemon flux; do
    codesign --force --sign - "$work/Flux.app/Contents/MacOS/$bin"
  done
  codesign --force --sign - "$work/Flux.app"
fi
codesign --verify --deep --strict --verbose=2 "$work/Flux.app"

stage="$work/dmg"
mkdir -p "$stage"
cp -R "$work/Flux.app" "$stage/Flux.app"
ln -s /Applications "$stage/Applications"

out_dir="${FLUX_DIST_DIR:-$root/dist}"
mkdir -p "$out_dir"
out="$out_dir/flux-ade_${version}_${arch}.dmg"
hdiutil create -volname "Flux $version" -srcfolder "$stage" -ov -format UDZO "$out"

if [[ -n "${FLUX_NOTARY_PROFILE:-}" ]]; then
  [[ -n "$identity" ]] || { echo "FLUX_NOTARY_PROFILE exige FLUX_MACOS_SIGN_IDENTITY" >&2; exit 1; }
  command -v xcrun >/dev/null 2>&1 || { echo "xcrun não encontrado" >&2; exit 1; }
  xcrun notarytool submit "$out" --keychain-profile "$FLUX_NOTARY_PROFILE" --wait
  xcrun stapler staple "$out"
fi
(cd "$out_dir" && shasum -a 256 "$(basename "$out")" > "$(basename "$out").sha256")
echo "$out"
