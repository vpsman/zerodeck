#!/bin/sh
# Runs after the target rootfs is assembled, before images are built.
set -eu

# CodeDeck uses only the OpenSSH client and its key generator.
for program in scp sftp ssh-agent ssh-add ssh-copy-id ssh-keyscan; do
	rm -f "${TARGET_DIR}/usr/bin/${program}"
done
rm -f "${TARGET_DIR}/usr/libexec/ssh-keysign" "${TARGET_DIR}/usr/libexec/ssh-pkcs11-helper"

# The desk owns the LCD: it switches the VT to graphics and grabs the
# keyboard. fbcon stays mapped to the LCD with a login on tty1, which shows
# only while the desk isn't running.
if [ -e "${TARGET_DIR}/etc/inittab" ] && ! grep -q '^tty1::' "${TARGET_DIR}/etc/inittab"; then
	echo 'tty1::respawn:/sbin/getty 0 tty1 linux' >> "${TARGET_DIR}/etc/inittab"
fi
# It and its apps play audio through the system-wide PipeWire.
sed -i '/zerodeck-desk/d' "${TARGET_DIR}/etc/inittab"
echo '::respawn:/bin/sh -c "PIPEWIRE_RUNTIME_DIR=/run/pipewire /usr/bin/zerodeck-desk 2>>/var/log/zerodeck-desk.log; sleep 2"' \
	>> "${TARGET_DIR}/etc/inittab"

# No USB gadget (dwc_otg is host only): drop its old console login.
sed -i '/ttyGS0/d' "${TARGET_DIR}/etc/inittab"

sed -i '/::respawn:\/usr\/bin\/zerodeck-bt-recovery/d' "${TARGET_DIR}/etc/inittab"
echo '::respawn:/usr/bin/zerodeck-bt-recovery watch' >> "${TARGET_DIR}/etc/inittab"

# Release stamp, read by zerodeck-update and the update bundle's manifest.
REPO="$(dirname "$0")/../.."
VERSION="$(git -C "${REPO}" describe --always --dirty 2>/dev/null || echo unknown)-$(date -u +%Y%m%dT%H%M%SZ)"
echo "VERSION=${VERSION}" > "${TARGET_DIR}/etc/zerodeck-release"

# Mount point for the boot partition (zerodeck-update mounts it on demand).
mkdir -p "${TARGET_DIR}/boot"

# p4 is the data partition, shared by both slots. SSH host keys live there,
# so the device keeps its identity across updates. It is encrypted; the
# initramfs (zerodeck-unlock) opens it as /dev/mapper/data.
mkdir -p "${TARGET_DIR}/data"
sed -i '/^\/dev\/mmcblk0p4[[:space:]]/d' "${TARGET_DIR}/etc/fstab"
if ! grep -q '^/dev/mapper/data' "${TARGET_DIR}/etc/fstab"; then
	printf '/dev/mapper/data\t/data\t\text4\tnoatime,errors=remount-ro\t0\t0\n' >> "${TARGET_DIR}/etc/fstab"
fi
rm -rf "${TARGET_DIR}/etc/dropbear"
ln -s /data/dropbear "${TARGET_DIR}/etc/dropbear"

# Wired networking is zerodeck-net (S40wired): drop any ifupdown stanza
# for eth0, which would race it with a second DHCP client.
if [ -e "${TARGET_DIR}/etc/network/interfaces" ]; then
	sed -i '/^auto eth0$/,$d' "${TARGET_DIR}/etc/network/interfaces"
fi

# Shutdown runs the stop scripts under a time limit, so one that hangs can't
# stop a reboot (unbinding the USB gadget at Host once did).
sed -i 's|^::shutdown:/etc/init.d/rcK$|::shutdown:/usr/libexec/zerodeck/shutdown|' "${TARGET_DIR}/etc/inittab"

# Feed the hardware watchdog; if userspace locks up the board resets, and a
# trial boot falls back to the committed slot.
if [ -e "${TARGET_DIR}/etc/inittab" ] && ! grep -q '/sbin/watchdog' "${TARGET_DIR}/etc/inittab"; then
	echo '::respawn:/sbin/watchdog -F -T 15 -t 5 /dev/watchdog' >> "${TARGET_DIR}/etc/inittab"
fi

# Accounts. root has a password for the local console only (no SSH login);
# deck is the owner's account (SSH with keys, sudo with its password); test
# images also get zdtest, for automation (the test keys, passwordless
# sudo). Password hashes and keys come from local/ (gitignored, never in CI
# or the public repo); without them root and deck are locked, which is what
# CI images get. Homes live on /data (/home -> /data/home), and S01data
# installs each user's authorized_keys from /etc/zerodeck/keys at boot.
#
# local/ is looked up as $ZERODECK_LOCAL, then the repo's local/, then
# ~/.config/zerodeck/local, so every worktree on the build host finds it.
# An image without them can't be logged into over SSH, and installing one
# as an update locks the owner out, so finding none is an error unless
# asked for: ZERODECK_LOCAL=none (implied in CI) builds the locked image.
if [ -z "${ZERODECK_LOCAL:-}" ]; then
	for dir in "$(dirname "$0")/../../local" "${HOME:-}/.config/zerodeck/local"; do
		if [ -d "${dir}" ]; then
			ZERODECK_LOCAL="${dir}"
			break
		fi
	done
fi
if [ -z "${ZERODECK_LOCAL:-}" ] && [ "${CI:-}" = true ]; then
	ZERODECK_LOCAL=none
fi
if [ -z "${ZERODECK_LOCAL:-}" ]; then
	echo "post-build: no private inputs (local/ or ~/.config/zerodeck/local);" >&2
	echo "post-build: set ZERODECK_LOCAL=none to build an image with locked accounts" >&2
	exit 1
fi
LOCAL="${ZERODECK_LOCAL}"
hash_for() {
	sed -n "s/^$1://p" "${LOCAL}/account-hashes" 2>/dev/null | head -n1
}
# The account's password hash from local/, or locked ("!": no password and,
# for dropbear, no login at all). Accounts made without a password get "*":
# no password, but key logins still work.
set_hash() {
	h=$(hash_for "$1")
	sed -i "s|^$1:[^:]*:|$1:${h:-!}:|" "${TARGET_DIR}/etc/shadow"
}
add_user() { # name uid groups
	if ! grep -q "^$1:" "${TARGET_DIR}/etc/passwd"; then
		echo "$1:x:$2:$2:$1:/home/$1:/bin/sh" >> "${TARGET_DIR}/etc/passwd"
		echo "$1:x:$2:" >> "${TARGET_DIR}/etc/group"
		echo "$1:*:20000:0:99999:7:::" >> "${TARGET_DIR}/etc/shadow"
	fi
	for g in $(echo "$3" | tr ',' ' '); do
		grep -q "^$g:" "${TARGET_DIR}/etc/group" || continue
		grep -qE "^$g:.*[:,]$1(,|$)" "${TARGET_DIR}/etc/group" ||
			sed -i -E "s/^($g:[^:]*:[^:]*:)(.*)$/\1\2,$1/; s/^($g:[^:]*:[^:]*:),/\1/" "${TARGET_DIR}/etc/group"
	done
}
del_user() {
	for f in passwd shadow group; do
		sed -i "/^$1:/d" "${TARGET_DIR}/etc/$f"
	done
	sed -i -E "s/([:,])$1(,|$)/\1\2/; s/,,/,/; s/:,/:/; s/,$//" "${TARGET_DIR}/etc/group"
}
set_hash root
add_user deck 1000 wheel,audio,video,input,users
set_hash deck
rm -rf "${TARGET_DIR}/root/.ssh"
rm -rf "${TARGET_DIR}/etc/zerodeck/keys"
install -d -m 0755 "${TARGET_DIR}/etc/zerodeck/keys"
[ -s "${LOCAL}/deck_authorized_keys" ] &&
	install -m 0644 "${LOCAL}/deck_authorized_keys" "${TARGET_DIR}/etc/zerodeck/keys/deck"
install -d -m 0750 "${TARGET_DIR}/etc/sudoers.d"
rm -f "${TARGET_DIR}/etc/sudoers.d/wheel" "${TARGET_DIR}/etc/sudoers.d/zdtest" "${TARGET_DIR}/etc/sudoers.d/zerodeck-mic"
printf '%s\n' '# Members of wheel (deck) may run anything, with their password.' \
	'%wheel ALL=(ALL:ALL) ALL' > "${TARGET_DIR}/etc/sudoers.d/wheel"
chmod 0440 "${TARGET_DIR}/etc/sudoers.d/wheel"
printf '%s\n' '# The microphone over SSH (zerodeck-mic) needs PipeWire, which runs as root.' \
	'deck ALL=(root) NOPASSWD: /usr/bin/zerodeck-mic' > "${TARGET_DIR}/etc/sudoers.d/zerodeck-mic"
chmod 0440 "${TARGET_DIR}/etc/sudoers.d/zerodeck-mic"
if [ -s "${LOCAL}/authorized_keys" ]; then
	add_user zdtest 1001 ""
	install -m 0644 "${LOCAL}/authorized_keys" "${TARGET_DIR}/etc/zerodeck/keys/zdtest"
	printf '%s\n' '# Test images only: automation (zdctl) as zdtest.' \
		'zdtest ALL=(ALL) NOPASSWD: ALL' > "${TARGET_DIR}/etc/sudoers.d/zdtest"
	chmod 0440 "${TARGET_DIR}/etc/sudoers.d/zdtest"
	# The initramfs also takes the passphrase over USB and Ethernet, and the
	# firewall lets SSH in.
	touch "${TARGET_DIR}/etc/zerodeck-test-image"
	install -D -m 0644 "$(dirname "$0")/firewall-debug.nft" "${TARGET_DIR}/etc/nftables.d/debug.nft"
	echo "post-build: test image (zdtest account, test keys, SSH open)"
else
	del_user zdtest
	rm -f "${TARGET_DIR}/etc/sudoers.d/zdtest" "${TARGET_DIR}/etc/zerodeck-test-image" \
		"${TARGET_DIR}/etc/nftables.d/debug.nft"
fi
grep -q '^@includedir /etc/sudoers.d' "${TARGET_DIR}/etc/sudoers" 2>/dev/null ||
	echo '@includedir /etc/sudoers.d' >> "${TARGET_DIR}/etc/sudoers"
if [ -d "${TARGET_DIR}/home" ] && [ ! -L "${TARGET_DIR}/home" ]; then
	rm -rf "${TARGET_DIR:?}/home"
fi
ln -sfn /data/home "${TARGET_DIR}/home"

# The firewall is loaded once, by S04firewall (with the test images' debug
# openings); the nftables package's own S35 would reload the base ruleset
# and drop those.
rm -f "${TARGET_DIR}/etc/init.d/S35nftables"

# System log on /data (rotated, 3 x 512 KiB), so a boot that went wrong can
# be read afterwards, e.g. after a trial update fell back.
mkdir -p "${TARGET_DIR}/etc/default"
echo 'SYSLOGD_ARGS="-O /data/log/messages -s 512 -b 3"' > "${TARGET_DIR}/etc/default/syslogd"

# ALSA through PipeWire: alsa-lib reads /etc/alsa/conf.d, PipeWire installs
# its plugin and "default is PipeWire" files in /usr/share/alsa/alsa.conf.d.
mkdir -p "${TARGET_DIR}/etc/alsa/conf.d"
for f in 50-pipewire.conf 99-pipewire-default.conf; do
	ln -sf "/usr/share/alsa/alsa.conf.d/$f" "${TARGET_DIR}/etc/alsa/conf.d/$f"
done

# SSH: keys only, never root.
echo 'DROPBEAR_ARGS="-s -w"' > "${TARGET_DIR}/etc/default/dropbear"

# Wi-Fi on the CM0: its CYW43439 has no external low-power clock, and the
# generic 43439 NVRAM asks for one (boardflags3=0x08000000), so the chip
# never starts ("brcmf_sdio_htclk: HT Avail timeout"). Raspberry Pi's
# firmware-nonfree 7edd4f5 adds CM0-specific names with boardflags3=0x04000000;
# the firmware package Buildroot ships predates it, so derive them here.
BRCM="${TARGET_DIR}/lib/firmware/brcm"
CM0="brcmfmac43439-sdio.raspberrypi,0-compute-module"
NVRAM="${TARGET_DIR}/lib/firmware/cypress/cyfmac43439-sdio.txt"
if [ -e "${NVRAM}" ]; then
	grep -q '^boardflags3=0x08000000$' "${NVRAM}" || grep -q '^boardflags3=0x04000000$' "${NVRAM}" || {
		echo "post-build: unexpected boardflags3 in ${NVRAM}" >&2
		exit 1
	}
	sed 's/^boardflags3=0x08000000$/boardflags3=0x04000000/' "${NVRAM}" > "${BRCM}/${CM0}.txt"
	ln -sf ../cypress/cyfmac43439-sdio.bin "${BRCM}/${CM0}.bin"
	ln -sf ../cypress/cyfmac43439-sdio.clm_blob "${BRCM}/${CM0}.clm_blob"
fi
