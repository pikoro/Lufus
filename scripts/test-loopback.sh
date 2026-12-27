#!/usr/bin/env bash
# Safe loopback disk & QEMU boot test harness for Lufus development.
# Usage:
#   ./scripts/test-loopback.sh create <image_path> [size_mb]
#   ./scripts/test-loopback.sh detach <loop_dev>
#   ./scripts/test-loopback.sh boot-bios <image_path>
#   ./scripts/test-loopback.sh boot-uefi <image_path>

set -euo pipefail

cmd="${1:-help}"
case "$cmd" in
  create)
    img="${2:?image path required}"
    size_mb="${3:-2048}"
    truncate -s "${size_mb}M" "$img"
    loop_dev="$(sudo losetup --find --show --partscan "$img")"
    echo "$loop_dev"
    ;;
  detach)
    loop_dev="${2:?loop device required (e.g. /dev/loop0)}"
    sudo losetup -d "$loop_dev"
    ;;
  boot-bios)
    img="${2:?image path required}"
    exec qemu-system-x86_64 \
      -m 2048 \
      -enable-kvm \
      -drive "file=${img},format=raw,if=virtio" \
      -boot order=c
    ;;
  boot-uefi)
    img="${2:?image path required}"
    ovmf=""
    for candidate in \
      /usr/share/OVMF/OVMF_CODE_4M.fd \
      /usr/share/OVMF/OVMF_CODE.fd \
      /usr/share/edk2/x64/OVMF_CODE.fd; do
      if [[ -f "$candidate" ]]; then
        ovmf="$candidate"
        break
      fi
    done
    if [[ -z "$ovmf" ]]; then
      echo "OVMF firmware not found. Install 'ovmf' (Debian/Ubuntu) or 'edk2-ovmf' (Fedora/Arch)." >&2
      exit 1
    fi
    exec qemu-system-x86_64 \
      -m 2048 \
      -enable-kvm \
      -drive "if=pflash,format=raw,readonly=on,file=${ovmf}" \
      -drive "file=${img},format=raw,if=virtio"
    ;;
  *)
    cat <<'EOF'
Lufus safe loopback & QEMU boot harness:
  create <image_path> [size_mb]  Create sparse raw image and attach loop device with --partscan
  detach <loop_dev>              Detach loop device
  boot-bios <image_path>         Boot raw disk image in QEMU (SeaBIOS)
  boot-uefi <image_path>         Boot raw disk image in QEMU (OVMF UEFI)
EOF
    ;;
esac
