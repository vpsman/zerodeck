# zerodeck

Firmware for the [M5Stack CardputerZero](https://docs.m5stack.com/en/CardputerZero),
the pocket Linux computer built on the Raspberry Pi CM0.

zerodeck is a [Buildroot](https://buildroot.org) external tree. It builds a
small, encrypted image with the Raspberry Pi boot firmware, a 64-bit
`rpi-6.18.y` kernel, M5Stack's CardputerZero drivers and overlays, and a
BusyBox userland. Everything zerodeck adds on top is written in Rust: the
on-screen desk, CodeDeck (a client for [T3 Code](https://github.com/pingdotgg/t3code)),
a Moonlight game-streaming client, the disk unlock screen and A/B updates.

<table>
  <tr>
    <td><img src="rust/crates/zerodeck-desk/tests/screenshots/launcher.png" width="320" alt="The desk launcher"></td>
    <td><img src="rust/crates/codedeck/tests/screenshots/combined-inbox.png" width="320" alt="CodeDeck's inbox across environments"></td>
  </tr>
  <tr>
    <td align="center">The desk</td>
    <td align="center">CodeDeck: one inbox across every T3 environment</td>
  </tr>
  <tr>
    <td><img src="rust/crates/codedeck/tests/screenshots/thread.png" width="320" alt="A CodeDeck thread"></td>
    <td><img src="rust/crates/codedeck/tests/screenshots/voice-live.png" width="320" alt="Starting a thread with push-to-talk"></td>
  </tr>
  <tr>
    <td align="center">Following and replying to a thread</td>
    <td align="center">New thread, with push-to-talk dictation</td>
  </tr>
  <tr>
    <td><img src="rust/crates/zerodeck-desk/tests/screenshots/settings.png" width="320" alt="Settings"></td>
    <td><img src="rust/crates/zerodeck-desk/tests/screenshots/audio-output.png" width="320" alt="Audio output"></td>
  </tr>
  <tr>
    <td align="center">Settings: daily controls first</td>
    <td align="center">Audio: speaker, 3.5 mm, HDMI, USB and Bluetooth</td>
  </tr>
  <tr>
    <td><img src="rust/crates/zerodeck-desk/tests/screenshots/vpn.png" width="320" alt="VPN servers"></td>
    <td><img src="rust/crates/zerodeck-desk/tests/screenshots/moon-hosts.png" width="320" alt="Moonlight hosts"></td>
  </tr>
  <tr>
    <td align="center">WireGuard and AmneziaWG servers</td>
    <td align="center">Moonlight hosts</td>
  </tr>
  <tr>
    <td><img src="rust/crates/zerodeck-unlock/tests/screenshots/unlock.png" width="320" alt="Disk unlock"></td>
    <td><img src="rust/crates/zerodeck-desk/tests/screenshots/monitor.png" width="320" alt="System monitor"></td>
  </tr>
  <tr>
    <td align="center">Whole-card encryption: unlock at boot</td>
    <td align="center">System monitor</td>
  </tr>
</table>

On an HDMI monitor, the lock and idle screens render at the monitor's own
resolution:

<img src="rust/crates/zerodeck-desk/tests/screenshots/lock-1920x1080.png" width="640" alt="The lock screen on HDMI">

Screenshots are the repo's reference renders, made from sample data.

## Features

- **Desk.** A launcher on the 320x170 LCD with a terminal, Wi-Fi, settings,
  VPN and power controls. Tools opens the file browser, system monitor,
  ping and traceroute. It has a PIN lock on the LCD and
  HDMI, and dims, blanks, locks and sleeps after configurable idle times.
  See [docs/desk.md](docs/desk.md).
- **CodeDeck**, an unofficial client for T3 Code. It reaches each T3
  environment over SSH, with a restricted key per machine. It pairs and
  re-pairs itself, and shows one inbox filtered by status: needs you,
  working, done, snoozed, settled. It can start threads in a project or with
  no project, create projects, answer approvals, settle and snooze threads,
  and take push-to-talk dictation. See [docs/codedeck.md](docs/codedeck.md).
- **Moonlight.** Streams from several Sunshine or Apollo hosts to HDMI, at
  the monitor's best mode, or on the LCD when disconnected. It has stream settings and
  sends the microphone to the host over VBAN.
- **Audio.** PipeWire, system-wide: speaker, 3.5 mm jack, HDMI, USB headsets
  and Bluetooth, including headset microphones with Music/Headset profiles.
  Output switches automatically and can be chosen by hand. Headset buttons
  work. See [docs/audio.md](docs/audio.md).
- **Networking.** Ethernet with DHCP on hotplug and manual overrides, plus
  Wi-Fi. Any number of WireGuard and AmneziaWG servers, full or split tunnel,
  added by hand, from a file or from a QR code.
- **Security.** Whole-card LUKS2 encryption (Adiantum, for a CPU without AES
  instructions) with an unlock screen. A firewall, key-only SSH with no root
  login, and sudo. See [docs/encryption.md](docs/encryption.md).
- **Updates.** A/B slots. An update boots once as a trial and is committed
  only when it comes back healthy; otherwise the device falls back to the
  previous slot.

> **Status:** in daily testing on hardware. The CardputerZero's own drivers
> come from M5Stack; see [docs/hardware.md](docs/hardware.md) for the board map.

## Build

You need a Linux host with the usual
[Buildroot prerequisites](https://buildroot.org/downloads/manual/manual.html#requirement).

```sh
git clone --recursive https://github.com/vpsman/zerodeck
cd zerodeck
make
```

The image is written to `output/images/sdcard.img`, and the update bundle to
`output/images/zerodeck-update.tar`. The first build takes a while, because
it downloads the toolchain and kernel into `dl/`; later builds reuse `dl/`
and `.ccache/`.

Other Buildroot targets pass straight through:

```sh
make menuconfig          # change packages/options
make savedefconfig       # write them back to configs/zerodeck_defconfig
make linux-menuconfig    # kernel options (persist them in board/cardputerzero/linux.fragment)
```

### Accounts and private inputs

Passwords and keys never live in the repo. The build reads them from
`$ZERODECK_LOCAL`, else the gitignored `local/` directory, else
`~/.config/zerodeck/local` (which every worktree on the build host shares):

| File | Effect |
|---|---|
| `local/account-hashes` | `user:hash` lines: `root` (local console only) and `deck` (sudo) |
| `local/deck_authorized_keys` | SSH keys for `deck`, the owner's account |
| `local/authorized_keys` | makes a **test image**: adds the `zdtest` automation account with these keys, and lets `zdctl` unlock the disk remotely |

Without them, `root` and `deck` are locked and nobody can log in over SSH,
so the build refuses to run unless you ask for that with
`ZERODECK_LOCAL=none`. CI images are built that way.

## Flash and update

Write the first image to the microSD card:

```sh
sudo dd if=output/images/sdcard.img of=/dev/sdX bs=4M conv=fsync status=progress
```

The first boot encrypts the card in place and shows a recovery key. After
that, `tools/zdctl` updates the device over USB or Ethernet:

```sh
tools/zdctl/target/release/zdctl update output/images/zerodeck-update.tar
```

The update installs into the other slot, boots it once, and commits it only if
its health checks pass. `zdctl flash` rewrites the whole card, and `zdctl
screenshot`, `logs` and `status` help with debugging.

## Layout

```
board/cardputerzero/
  config.txt, cmdline.txt     Raspberry Pi boot configuration and overlays
  linux.fragment              kernel config on top of bcm2711_defconfig
  initramfs/, mkinitramfs.sh  early boot: unlock, encryption, A/B trial
  rootfs-overlay/             init scripts, firewall, audio and network config
  post-build.sh, post-image.sh, genimage.cfg.in
  patches/                    BR2_GLOBAL_PATCH_DIR (hashes, driver patches)
configs/zerodeck_defconfig
package/                      zerodeck Buildroot packages
  m5stack-cardputerzero-drivers/  M5Stack's kernel modules, overlays, firmware
  amneziawg-module/, amneziawg-tools/
  zerodeck-rust/              builds the rust/ workspace (vendored, offline)
rust/                         zerodeck's Rust workspace
  crates/zerodeck-desk/       the desk
  crates/codedeck/            the T3 Code client
  crates/zerodeck-stream/     the Moonlight client
  crates/zerodeck-unlock/     the disk unlock screen
  crates/zerodeck-update/     A/B updates
  crates/zerodeck-net/, zerodeck-vpn/   wired networking, VPN
tools/zdctl/                  host tool: update, flash, logs, screenshots
tools/codedeck/               the SSH gate CodeDeck's key is restricted to
buildroot/                    Buildroot (git submodule)
```

## License

MIT, see [LICENSE](LICENSE). The desk embeds bitmaps of the Rajdhani and
Barlow typefaces under the SIL Open Font License 1.1
([rust/crates/ui/fonts/LICENSE.txt](rust/crates/ui/fonts/LICENSE.txt);
`zerodeck-desk --font-licenses` prints it). Buildroot, the Linux kernel,
M5Stack's drivers, AmneziaWG (GPL-2.0, downloaded at build time) and the
other packages they build keep their own licenses.
