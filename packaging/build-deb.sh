#!/usr/bin/env bash
# Build a Debian/Ubuntu `.deb` package for Lufus (including lufus, lufus-gui, lufus-helper,
# bcdboot, bcdedit, dism, Polkit policy, desktop entry, icon, and bundled resources).
#
# Usage:
#   ./packaging/build-deb.sh [--with-gtk4]

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="0.2.1"
ARCH="$(dpkg --print-architecture)"
PKG_NAME="lufus"
OUT_DEB="${ROOT}/packaging/${PKG_NAME}_${VERSION}_${ARCH}.deb"
STAGE="$(mktemp -d)"
trap 'rm -rf "${STAGE}"' EXIT

WITH_GTK4=0
if [[ "${1:-}" == "--with-gtk4" ]]; then
  WITH_GTK4=1
fi

cd "${ROOT}"
if [[ ! -x target/release/lufus || ! -x target/release/lufus-helper ]]; then
  echo "Building release binaries..."
  cargo build --release --workspace
fi
if (( WITH_GTK4 == 1 )); then
  echo "Building lufus-gui with GTK4 + libadwaita..."
  cargo build --release -p lufus-gui --features gtk4
fi

# Install binaries
install -Dm755 target/release/lufus "${STAGE}/usr/bin/lufus"
install -Dm755 target/release/lufus-gui "${STAGE}/usr/bin/lufus-gui"
install -Dm755 target/release/bcdboot "${STAGE}/usr/bin/bcdboot"
install -Dm755 target/release/bcdedit "${STAGE}/usr/bin/bcdedit"
install -Dm755 target/release/dism "${STAGE}/usr/bin/dism"
install -Dm755 target/release/lufus-helper "${STAGE}/usr/libexec/lufus-helper"

# Install Polkit policy, desktop entry, icon, and resources
install -Dm644 polkit/org.lufus.helper.policy \
  "${STAGE}/usr/share/polkit-1/actions/org.lufus.helper.policy"
install -Dm644 packaging/org.lufus.Lufus.desktop \
  "${STAGE}/usr/share/applications/org.lufus.Lufus.desktop"
if [[ -f resources/icons/rufus-256.png ]]; then
  install -Dm644 resources/icons/rufus-256.png \
    "${STAGE}/usr/share/icons/hicolor/256x256/apps/org.lufus.Lufus.png"
fi

install -dm755 "${STAGE}/usr/share/lufus"
cp -r resources "${STAGE}/usr/share/lufus/resources"

# Compute Installed-Size in KiB
INSTALLED_SIZE="$(du -sk "${STAGE}" | awk '{print $1}')"

GUI_DEPS=""
if (( WITH_GTK4 == 1 )); then
  GUI_DEPS=", libgtk-4-1, libadwaita-1-0"
fi

mkdir -p "${STAGE}/DEBIAN"
cat > "${STAGE}/DEBIAN/control" <<EOF
Package: ${PKG_NAME}
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: Aaron <dccpikoro@gmail.com>
Homepage: https://github.com/pikoro/Lufus
Depends: libc6, dosfstools, e2fsprogs${GUI_DEPS}
Recommends: ntfs-3g, exfatprogs, xorriso, wimtools, udftools, polkitd
Description: Native Linux port of Rufus 4.16 in Rust
 Lufus creates bootable Linux, FreeDOS, Windows 10/11, and Windows To Go
 USB drives on native Linux. Includes a shared Rust core, Polkit-isolated
 privileged helper, CLI/GUI frontends, and standalone native Linux
 bcdboot, bcdedit, and dism utilities.
EOF

dpkg-deb --build --root-owner-group "${STAGE}" "${OUT_DEB}"
echo "Built: ${OUT_DEB}"
