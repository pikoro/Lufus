#!/usr/bin/env bash
# Build local release artifacts in dist/:
#   - lufus_<ver>_<arch>.deb
#   - lufus-<ver>-linux-<arch>.tar.gz (prebuilt binaries + resources + polkit + desktop entry)
#   - lufus-<ver>-source.tar.gz (clean source archive)
#   - lufus-<ver>-1.<arch>.rpm (if rpmbuild is installed)
#   - SHA256SUMS.txt
#
# Usage:
#   ./packaging/build-release.sh [--with-gtk4]

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="0.2.2"
DEB_ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
UNAME_ARCH="$(uname -m)"
DIST="${ROOT}/dist"

mkdir -p "${DIST}"
cd "${ROOT}"

# 1. Build .deb (and release binaries)
./packaging/build-deb.sh "${1:-}"
cp "packaging/lufus_${VERSION}_${DEB_ARCH}.deb" "${DIST}/"

# 2. Build binary .tar.gz
STAGE="$(mktemp -d)"
trap 'rm -rf "${STAGE}"' EXIT
BUNDLE="${STAGE}/lufus-${VERSION}-linux-${UNAME_ARCH}"
mkdir -p "${BUNDLE}/bin" "${BUNDLE}/libexec" "${BUNDLE}/polkit" "${BUNDLE}/packaging"
cp target/release/lufus target/release/lufus-gui target/release/bcdboot target/release/bcdedit target/release/dism "${BUNDLE}/bin/"
cp target/release/lufus-helper "${BUNDLE}/libexec/"
cp polkit/org.lufus.helper.policy "${BUNDLE}/polkit/"
cp packaging/org.lufus.Lufus.desktop packaging/install-local.sh "${BUNDLE}/packaging/"
cp README.md LICENSE "${BUNDLE}/"
cp -r resources "${BUNDLE}/resources"
tar -C "${STAGE}" -czf "${DIST}/lufus-${VERSION}-linux-${UNAME_ARCH}.tar.gz" "lufus-${VERSION}-linux-${UNAME_ARCH}"

# 3. Build clean source .tar.gz
if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  git archive --format=tar.gz --prefix="lufus-${VERSION}/" HEAD -o "${DIST}/lufus-${VERSION}-source.tar.gz"
else
  tar --exclude='./target' --exclude='./dist' --exclude='./sandbox' --exclude='./rufus-4.16' \
      --exclude='./rufus-4.16.tar.gz' --exclude='./.git' \
      -czf "${DIST}/lufus-${VERSION}-source.tar.gz" .
fi

# 4. Build .rpm only on RPM-based distros when rpmbuild is available (and not skipped)
if [[ "${SKIP_RPM:-0}" != "1" ]] && command -v rpmbuild >/dev/null 2>&1 && grep -qiE 'ID(_LIKE)?=.*(fedora|rhel|centos|suse)' /etc/os-release 2>/dev/null; then
  mkdir -p "${HOME}/rpmbuild"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
  rpmbuild -bb --define "_topdir ${HOME}/rpmbuild" --define "srcroot ${ROOT}" packaging/lufus.spec
  cp "${HOME}/rpmbuild/RPMS"/*/*.rpm "${DIST}/"
else
  echo "Note: skipping local .rpm build (built on Fedora by .github/workflows/release.yml)."
fi

# 5. Checksums
(cd "${DIST}" && sha256sum *.deb *.tar.gz 2>/dev/null > SHA256SUMS.txt)
ls -lh "${DIST}"
