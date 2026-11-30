# Encryption

Everything on the card except the boot partition is encrypted with LUKS2:
both root slots (p2, p3) and the data partition (p4). The cipher is Adiantum
(`xchacha12,aes-adiantum-plain64`, 4 KiB sectors). The CardputerZero's
BCM2710 has no AES instructions, and Adiantum is fast with NEON alone.

The boot partition holds the firmware, kernels and initramfs, and is neither
encrypted nor verified. Encryption protects a lost or stolen device. It does
not protect against someone who can change the card and then give it back
to you.

## Keys

- **/data** opens with your passphrase (Argon2id, 128 MiB, about 2 s) or
  with the recovery key shown on first boot.
- **Root slots** open with a random key file, `/data/zerodeck/root.key`. A
  boot therefore runs Argon2 only once, and updates can write the inactive
  slot without asking for the passphrase.

## Boot

The firmware loads the slot's kernel and `initrd.img`. The initramfs `/init`
loads the LCD, keyboard and dm-crypt modules and runs `zerodeck-unlock`:

1. It asks for the passphrase. Tab shows or hides it, and the recovery key
   works too.
2. It opens p4 as `/dev/mapper/data`.
3. It reads the root key and opens the slot named by `zerodeck.root=` as
   `/dev/mapper/root`.

`/init` then mounts that root and switches to it. fstab mounts
`/dev/mapper/data` on /data.

## First boot

A freshly flashed card is not encrypted yet. `zerodeck-unlock` sets it up:

1. Choose a passphrase (at least 8 characters, typed twice).
2. Write down the recovery key.
3. p4 grows to the end of the card and is formatted encrypted. Anything
   on it from the image is discarded.
4. The running root is copied, encrypted, into the other slot and read back.
   Then the running slot is reformatted encrypted and filled from that copy.
   `/data/zerodeck/encrypt-state` records the step, so power loss resumes
   instead of corrupting the system.

This takes about two minutes. It only starts from a full flash: a tryboot
(an update under trial) refuses, because encrypting would destroy the slot
it falls back to.

A full flash (`zdctl flash`) rewrites p4 and the running slot with the plain
image, so it is a factory reset: the next boot sets encryption up again.

## Updates

`zerodeck-update install` opens the inactive slot with the root key and
writes the new root filesystem into it. If that slot is not encrypted yet,
it formats it first. The update bundle itself is unencrypted, since it is
the public image.

## Test images

Test images (built with `local/authorized_keys`) also accept the passphrase
over the USB serial gadget, so `zdctl` can unlock a device after an update's
reboot. Set `passphrase_file` in `~/.config/zerodeck/zdctl.conf` to a file
that holds the passphrase. While the device waits at its unlock screen,
`zdctl update`, `flash` and `wait` send the passphrase. An update on trial
that nobody unlocks within 5 minutes reboots into the committed slot. On first boot they
set it, and the recovery key is saved next to it as `FILE.recovery`.

Release images take the passphrase from the keyboard only.
