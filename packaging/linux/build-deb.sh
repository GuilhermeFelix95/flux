#!/usr/bin/env bash
# Gera dist/flux-ade_<versão>_<arch>.deb com flux, flux-daemon e flux-app.
# Requer: cargo, mold, dpkg-dev. Não instala nada no sistema.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
umask 022

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
# No Debian, "~" ordena a pré-release antes da versão final.
deb_version="${version/-/\~}"
arch="$(dpkg --print-architecture)"
target="${CARGO_TARGET_DIR:-$root/target}"

cargo build --release --locked -p flux-app -p flux-daemon -p flux-cli

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
pkg="$work/pkg"
bins=(flux flux-daemon flux-app)

for bin in "${bins[@]}"; do
  install -Dm755 "$target/release/$bin" "$pkg/usr/bin/$bin"
done
install -Dm644 packaging/linux/flux.desktop "$pkg/usr/share/applications/flux.desktop"
install -Dm644 crates/flux-app/assets/brand/flux-256.png "$pkg/usr/share/icons/hicolor/256x256/apps/flux.png"

doc="$pkg/usr/share/doc/flux-ade"
install -Dm644 LICENSE "$doc/copyright"
install -Dm644 THIRD_PARTY_NOTICES.md "$doc/THIRD_PARTY_NOTICES.md"
install -Dm644 crates/flux-app/assets/fonts/OFL.txt "$doc/OFL.txt"
install -Dm644 docs/plugins.md "$doc/plugins.md"

# Plugins de exemplo: o daemon não os carrega daqui; o usuário copia ou aponta em extra_paths.
git ls-files plugins | while read -r file; do
  install -Dm644 "$file" "$pkg/usr/share/flux/$file"
done

# Bibliotecas ligadas vêm do dpkg-shlibdeps; as demais são abertas por dlopen ou executadas.
mkdir -p "$work/debian"
printf 'Source: flux-ade\n\nPackage: flux-ade\nArchitecture: any\n' > "$work/debian/control"
shlibs="$(cd "$work" && dpkg-shlibdeps -O "${bins[@]/#/pkg/usr/bin/}" | sed -n 's/^shlibs:Depends=//p')"
runtime="libvulkan1, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libfontconfig1, libfreetype6, libnotify-bin, git, curl, unzip, tar, xdg-utils"

mkdir -p "$pkg/DEBIAN"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: flux-ade
Version: $deb_version
Architecture: $arch
Maintainer: Flux <noreply@localhost>
Installed-Size: $(du -sk "$pkg/usr" | cut -f1)
Depends: $shlibs, $runtime
Recommends: mesa-vulkan-drivers, gnome-keyring
Suggests: gh, python3, nodejs
Section: devel
Priority: optional
Description: Ambiente de desenvolvimento com agentes (beta $version)
 Aplicativo desktop (flux-app), daemon local (flux-daemon) e CLI (flux).
CONTROL

mkdir -p dist
out="dist/flux-ade_${deb_version}_${arch}.deb"
SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)" dpkg-deb --root-owner-group --build "$pkg" "$out"
(cd dist && sha256sum "$(basename "$out")" > "$(basename "$out").sha256")
echo "$root/$out"
