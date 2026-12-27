#!/usr/bin/env bash
# Install Lufus release binaries, resources, Polkit policy, and desktop entry locally.
set -euo pipefail

PREFIX="${PREFIX:-/usr/local}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

echo "Installing Lufus into ${PREFIX}..."
sudo install -Dm755 "${ROOT}/target/release/lufus" "${PREFIX}/bin/lufus"
sudo install -Dm755 "${ROOT}/target/release/lufus-gui" "${PREFIX}/bin/lufus-gui"
sudo install -Dm755 "${ROOT}/target/release/bcdboot" "${PREFIX}/bin/bcdboot"
sudo install -Dm755 "${ROOT}/target/release/bcdedit" "${PREFIX}/bin/bcdedit"
sudo install -Dm755 "${ROOT}/target/release/dism" "${PREFIX}/bin/dism"
sudo install -Dm755 "${ROOT}/target/release/lufus-helper" "/usr/libexec/lufus-helper"
sudo install -Dm644 "${ROOT}/polkit/org.lufus.helper.policy" "/usr/share/polkit-1/actions/org.lufus.helper.policy"
sudo install -Dm644 "${ROOT}/packaging/org.lufus.Lufus.desktop" "${PREFIX}/share/applications/org.lufus.Lufus.desktop"
sudo mkdir -p "/usr/share/lufus"
sudo cp -r "${ROOT}/resources" "/usr/share/lufus/"

echo "Done! Run 'lufus doctor' to verify installation."
