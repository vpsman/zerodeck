#!/bin/bash
# Assembles the A/B boot partition, sdcard.img and the update bundle
# (zerodeck-update.tar, installed with `zerodeck-update install`).
set -euo pipefail

BOARD_DIR="$(dirname "$0")"
FW="${BINARIES_DIR}/rpi-firmware"
KERNEL="$(sed -n 's/^kernel=//p' "${FW}/config.txt")"
VERSION="$(sed -n 's/^VERSION=//p' "${TARGET_DIR}/etc/zerodeck-release")"

# One slot's boot files. cmdline.txt keeps zerodeck.root=@ROOT@, which
# zerodeck-update replaces with the slot's partition when it installs; the
# initramfs opens that partition as /dev/mapper/root.
SLOT="${BINARIES_DIR}/slot"
rm -rf "${SLOT}"
mkdir -p "${SLOT}"
cp "${BINARIES_DIR}/${KERNEL}" "${BINARIES_DIR}"/*.dtb "${SLOT}/"
# The CM0 connects its Broadcom controller over UART. hci_bcm applies
# this property after loading firmware, including when the serdev is rebound.
cm0="${SLOT}/bcm2710-rpi-cm0.dtb"
bt_node="$(fdtget "$cm0" /__symbols__ bt)"
fdtput -t bx "$cm0" "$bt_node" brcm,bt-pcm-int-params 01 02 00 01 01
cp -r "${FW}/overlays" "${SLOT}/"
sed 's|zerodeck.root=[^ ]*|zerodeck.root=@ROOT@|' "${FW}/cmdline.txt" > "${SLOT}/cmdline.txt"
grep -q 'zerodeck.root=@ROOT@' "${SLOT}/cmdline.txt"
"${BOARD_DIR}/mkinitramfs.sh" "${SLOT}/initrd.img"
cp "${FW}/config.txt" "${SLOT}/config.txt"

# Update bundle: the manifest first (version, then size and sha256 of each
# file), then boot/*, then rootfs.ext4.
BUNDLE="${BINARIES_DIR}/bundle"
rm -rf "${BUNDLE}"
mkdir -p "${BUNDLE}"
cp -r "${SLOT}" "${BUNDLE}/boot"
cp -L "${BINARIES_DIR}/rootfs.ext4" "${BUNDLE}/rootfs.ext4"
(
	cd "${BUNDLE}"
	mapfile -t files < <(find boot -type f | LC_ALL=C sort; echo rootfs.ext4)
	{
		echo "version ${VERSION}"
		for f in "${files[@]}"; do
			echo "file ${f} $(stat -c %s "${f}") $(sha256sum "${f}" | cut -d' ' -f1)"
		done
	} > manifest
	tar --format=ustar --owner=0 --group=0 --numeric-owner --mtime=@0 \
		-cf "${BINARIES_DIR}/zerodeck-update.tar" manifest "${files[@]}"
)

# Boot partition for a fresh card: the firmware, slot a, and config.txt
# selecting it. Slot b is filled by the first update.
BOOT="${BINARIES_DIR}/boot-ab"
rm -rf "${BOOT}"
mkdir -p "${BOOT}/a"
find "${FW}" -maxdepth 1 -type f ! -name config.txt ! -name cmdline.txt \
	-exec cp {} "${BOOT}/" \;
cp -r "${SLOT}/." "${BOOT}/a/"
sed -i 's|@ROOT@|/dev/mmcblk0p2|' "${BOOT}/a/cmdline.txt"
cp "${BUNDLE}/manifest" "${BOOT}/a/manifest"
# Slot a is the committed slot from the start (zerodeck-update switch only
# selects committed slots). logs/ is where test images' initramfs saves a
# failed boot's diagnostics; it exists up front so that never adds a root
# directory entry next to config.txt.
: > "${BOOT}/a/committed"
mkdir -p "${BOOT}/logs"
{ cat "${FW}/config.txt"; printf '\n[all]\nos_prefix=a/\n'; } > "${BOOT}/config.txt"

GENIMAGE_CFG="${BINARIES_DIR}/genimage.cfg"
GENIMAGE_TMP="${BUILD_DIR}/genimage.tmp"
FILES=()
for i in "${BOOT}"/*; do
	FILES+=( "${i#${BINARIES_DIR}/}" )
done
BOOT_FILES=$(printf '\\t\\t\\t"%s",\\n' "${FILES[@]}")
sed "s|#BOOT_FILES#|${BOOT_FILES}|" "${BOARD_DIR}/genimage.cfg.in" > "${GENIMAGE_CFG}"

# genimage copies --rootpath wholesale; hand it an empty dir since the
# rootfs is already built as rootfs.ext4.
ROOTPATH_TMP="$(mktemp -d)"
trap 'rm -rf "${ROOTPATH_TMP}"' EXIT
rm -rf "${GENIMAGE_TMP}"

genimage \
	--rootpath "${ROOTPATH_TMP}" \
	--tmppath "${GENIMAGE_TMP}" \
	--inputpath "${BINARIES_DIR}" \
	--outputpath "${BINARIES_DIR}" \
	--config "${GENIMAGE_CFG}"

echo "zerodeck ${VERSION}: sdcard.img and zerodeck-update.tar"
