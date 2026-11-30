#!/bin/bash
# Build the initramfs (gzip'd newc cpio) from the target tree: busybox,
# cryptsetup, mke2fs, kmod, zerodeck-unlock with their libraries, the modules
# the LCD, keyboard and dm-crypt need, and initramfs/init.
# Usage: mkinitramfs.sh OUTPUT   (TARGET_DIR, HOST_DIR, BUILD_DIR from Buildroot)
set -euo pipefail

OUT="$1"
BOARD_DIR="$(cd "$(dirname "$0")" && pwd)"
T="${TARGET_DIR}"
KVER="$(ls "${T}/lib/modules")"
MODDIR="lib/modules/${KVER}"
GEN_INIT_CPIO="$(ls "${BUILD_DIR}"/linux-*/usr/gen_init_cpio | head -n1)"

ROOT="$(mktemp -d)"
trap 'rm -rf "${ROOT}"' EXIT

# Copy a target path into the initramfs, keeping symlinks as symlinks.
put() {
	local rel="${1#/}"
	[ -e "${ROOT}/${rel}" ] || [ -L "${ROOT}/${rel}" ] && return 0
	mkdir -p "${ROOT}/$(dirname "${rel}")"
	if [ -L "${T}/${rel}" ]; then
		local dest
		dest="$(readlink "${T}/${rel}")"
		ln -s "${dest}" "${ROOT}/${rel}"
		case "${dest}" in
		/*) put "${dest}" ;;
		*) put "$(dirname "/${rel}")/${dest}" ;;
		esac
	else
		cp -a "${T}/${rel}" "${ROOT}/${rel}"
	fi
}

# An ELF and, recursively, the shared libraries it needs.
lib_path() {
	local d
	for d in lib usr/lib lib64 usr/lib64; do
		if [ -e "${T}/${d}/$1" ]; then
			echo "/${d}/$1"
			return
		fi
	done
	echo "mkinitramfs: library $1 not found" >&2
	exit 1
}
declare -A SEEN
put_elf() {
	local path="$1" lib
	[ -n "${SEEN[${path}]:-}" ] && return 0
	SEEN[${path}]=1
	put "${path}"
	for lib in $(readelf -d "${T}/${path}" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p'); do
		put_elf "$(lib_path "${lib}")"
	done
}

# The aarch64 loader searches /lib64 and /usr/lib64 (symlinks to lib).
for d in lib64 usr/lib64; do
	if [ -L "${T}/${d}" ]; then
		mkdir -p "${ROOT}/$(dirname "${d}")"
		ln -s "$(readlink "${T}/${d}")" "${ROOT}/${d}"
	fi
done
put_elf /bin/busybox
put_elf /usr/sbin/cryptsetup
put_elf /sbin/mke2fs
put_elf /usr/bin/kmod
# kmod opens its decompressor with dlopen, so readelf can't see it.
put_elf "$(lib_path liblzma.so.5)"
put_elf /usr/bin/zerodeck-unlock
put "$(readelf -l "${T}/bin/busybox" | sed -n 's/.*interpreter: \(.*\)\]/\1/p')"
for app in sh mount umount mkdir ln cat ls rm rmdir head cut tr sleep usleep udhcpc udhcpd ip kill killall pidof grep netstat awk dmesg tail sed printf touch \
	switch_root reboot; do
	ln -sf busybox "${ROOT}/bin/${app}"
done
for app in modprobe insmod depmod; do
	ln -sf ../usr/bin/kmod "${ROOT}/sbin/${app}"
done
[ -e "${T}/etc/mke2fs.conf" ] && put /etc/mke2fs.conf
[ -e "${T}/etc/zerodeck-test-image" ] && put /etc/zerodeck-test-image
put /lib/firmware/cardputerzero,st7789v_lcd.bin

# Modules: everything crypto and device-mapper (algorithms load on demand by
# alias), the named board drivers and USB serial gadget, with dependencies.
WANT=(m5ioe1 gpio_forwarder pwm_bl_m5stack panel_mipi_dbi_m
	tca8418_keypad_m5stack i2c_bcm2835 spi_bcm2835 libcomposite usb_f_acm usb_f_ncm
	nls_iso8859_1 r8152 cdc_ether ax88179_178a sr9700 sr9800)
mapfile -t MODS < <(
	cd "${T}/${MODDIR}"
	find kernel/crypto kernel/lib/crypto kernel/arch/arm64/crypto kernel/arch/arm64/lib \
		kernel/drivers/md -name '*.ko*' 2>/dev/null
	for m in "${WANT[@]}"; do
		pat="$(echo "${m}" | sed 's/[-_]/[-_]/g')"
		f="$(find . -regextype posix-extended -regex ".*/${pat}\.ko(\.xz|\.gz|\.zst)?" | head -n1)"
		[ -n "${f}" ] || { echo "mkinitramfs: module ${m} not found" >&2; exit 1; }
		echo "${f#./}"
	done
)
declare -A MOD_SEEN
put_mod() {
	local m="$1" dep
	[ -n "${MOD_SEEN[${m}]:-}" ] && return 0
	MOD_SEEN[${m}]=1
	put "/${MODDIR}/${m}"
	for dep in $(sed -n "s|^${m}:||p" "${T}/${MODDIR}/modules.dep"); do
		put_mod "${dep}"
	done
}
for m in "${MODS[@]}"; do
	put_mod "${m}"
done
for f in modules.builtin modules.builtin.modinfo modules.order; do
	[ -e "${T}/${MODDIR}/${f}" ] && put "/${MODDIR}/${f}"
done
"${HOST_DIR}/sbin/depmod" -b "${ROOT}" "${KVER}"
cp -r "${T}/etc/modprobe.d" "${ROOT}/etc/" 2>/dev/null || true

install -m 0755 "${BOARD_DIR}/initramfs/init" "${ROOT}/init"
install -D -m 0755 "${BOARD_DIR}/initramfs/udhcpc.script" "${ROOT}/etc/udhcpc.script"
put /usr/libexec/zerodeck/usb-gadget
mkdir -p "${ROOT}"/{dev,proc,sys,run,tmp,mnt,newroot}

# gen_init_cpio writes /dev/console itself, so the kernel has a console
# before devtmpfs is mounted, and needs no root to make device nodes.
LIST="$(mktemp)"
{
	echo "dir /dev 0755 0 0"
	echo "nod /dev/console 0600 0 0 c 5 1"
	(cd "${ROOT}" && find . -mindepth 1 | LC_ALL=C sort) | while read -r p; do
		p="${p#.}"
		[ "${p}" = /dev ] && continue
		mode="$(stat -c %a "${ROOT}${p}")"
		if [ -L "${ROOT}${p}" ]; then
			echo "slink ${p} $(readlink "${ROOT}${p}") 0777 0 0"
		elif [ -d "${ROOT}${p}" ]; then
			echo "dir ${p} ${mode} 0 0"
		else
			echo "file ${p} ${ROOT}${p} ${mode} 0 0"
		fi
	done
} > "${LIST}"
"${GEN_INIT_CPIO}" -t 0 "${LIST}" | gzip -9n > "${OUT}"
rm -f "${LIST}"
echo "mkinitramfs: ${OUT} ($(stat -c %s "${OUT}") bytes)"
