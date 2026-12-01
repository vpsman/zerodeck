# CardputerZero hardware notes

Sources:
- the [M5Stack docs](https://docs.m5stack.com/en/CardputerZero) and the
  [V0.6.1 schematic](https://m5stack-doc.oss-cn-shenzhen.aliyuncs.com/1243/C154-CardputerZERO_SCH_V0.6.1_20260702.pdf)
- M5Stack's CardputerZero OS image (`cardputerzero-trixie-arm64-stable`,
  2026-11-19), from the [M5 Imager catalog](https://cardputer-zero-repo.oss-cn-shenzhen.aliyuncs.com/os-list.json):
  its `config.txt` and decompiled overlays
- M5Stack's driver and overlay sources,
  [m5stack/m5stack-linux-dtoverlays](https://github.com/m5stack/m5stack-linux-dtoverlays)
  (GPL-2.0), which zerodeck builds as `package/m5stack-cardputerzero-drivers`

`Gn` is a CM0 GPIO. `PYGn` is pin n on the M5IOE1 expander; the Linux GPIO
offset on the expander's gpiochip is n−1.

## Compute

| | |
|---|---|
| Module | Raspberry Pi Compute Module 0 (CM0 / CM0 Lite) |
| SoC | RP3A0 (BCM2710A1), 4x Cortex-A53 @ 1 GHz, VideoCore IV |
| RAM | 512 MB LPDDR2 |
| Boot | microSD (Lite has no eMMC) |
| Radio | 2.4 GHz 802.11 b/g/n, Bluetooth 4.2 / BLE (on the CM0) |
| Base DT | `broadcom/bcm2710-rpi-cm0` |

## Peripherals and drivers

| Function | Part | Bus / pins | Driver (module) | Overlay |
|---|---|---|---|---|
| I/O expander | M5IOE1 | I2C1 0x4F | `m5stack,m5ioe1` (`m5ioe1`): gpiochip, 4 PWM, ADC | cardputerzero-v5 |
| LCD 1.9" 320x170 | ST7789V3 | SPI0 CS0 (G8), DC G25, 60 MHz | `panel-mipi-dbi-m5stack` (`panel-mipi-dbi-m`) + `/lib/firmware/cardputerzero,st7789v_lcd.bin` | cardputerzero-v5 |
| LCD backlight | | M5IOE1 PWM ch 3 (PYG10), 50 µs period, 101 levels | `m5stack,pwm-backlight` (`pwm_bl_m5stack`) | cardputerzero-v5 |
| Keyboard, 46 keys | TCA8418 | I2C1 0x34, INT G27, reset PYG3 | `m5stack,tca8418c` (`tca8418_keypad_m5stack`), 3 layers | cardputerzero-v5 |
| Key LEDs | | Sym PYG11, Caps PYG8, Fn PYG9 | driven by the keyboard driver | |
| Audio codec | ES8389 | I2C1 0x10, I2S (G18-21), MCLK 12.288 MHz | `everest,es8390` (`es8389_m5stack`) | cardputerzero-v5 |
| Speaker amp | AW8737A | enable G24 | `simple-audio-amplifier` (`simple-amplifier`) | cardputerzero-v5 |
| Sound card | | HP detect G17 | `m5stack,cardputerzero-audio` (`cardputerzero-audio`) | cardputerzero-v5 |
| RTC | RX8130CE | I2C1 0x32 | `epson,rx8130` (in-tree `rtc-ds1307`) | cardputerzero-v5 |
| Power switch | | G6 (falling edge) | `cardputerzero,powerfail-suo` (`powerfail_suo`): SysRq sync/umount/off, backlight off | cardputerzero-v5 |
| SPI0 CS2 | | G22 | `m5stack,gpio-forwarder` (`gpio-forwarder`) | cardputerzero-v5 |
| Fuel gauge | BQ27220 | I2C1 0x55 | `ti,bq27220` (M5Stack `bq27xxx_battery`) | bq27220_v5 |
| IMU | BMI270 + BMM150 | I2C1 | `bmi270_core/_i2c`, `bmc150_magn_bmi270` + `bmi270-init-data.fw` | bmi270_bmm150_overlay |
| IR | | TX G12, RX G13 | in-tree `gpio-ir-tx`, `gpio-ir-recv` | stock |
| Camera | IMX219 8 MP (camera-equipped units) | CSI | in-tree | `imx219` overlay, bcm2835-unicam (1640×1232 binned RAW10 for QR scanning) |
| USB hub | GL852G | Host/Slave switch | | `dwc_otg` (host only) |
| Ethernet | SR9900A (USB) | hub port 1 | `r8152` (USB ID `0fe6:9900`) | |

Also exposed as `gpio-leds` by the overlay: `grove_fun` (G4, Grove UART/I2C
mux), `ext_usb_gpio_fun` (PYG1, HAT USB/GPIO mux), `ext_5v_out` (PYG13),
`grove_5v_out` (PYG4).

The udev rules from M5Stack's package create `/dev/fb_lcd`,
`/dev/dri/cardputer-zero-internal` and `/dev/input/cardputer-zero-internal`.

The LCD's SPI device reports `MODALIAS=spi:st7789v_lcd` (SPI uevents carry
only the compatible's part after the comma, never an `of:` alias), and
M5Stack's `panel-mipi-dbi-m` has no matching `spi_device_id`, so udev never
loads it: the backlight comes on and the screen stays dark. zerodeck maps the
alias in `/etc/modprobe.d/cardputerzero-lcd.conf`. The in-tree
`panel-mipi-dbi` registers the same SPI driver name, so only one of the two
can be loaded.

The CM0's radio is a CYW43439 (brcmfmac reports `BCM43439/5`) with no
external low-power clock. The generic 43439 NVRAM asks for one
(`boardflags3=0x08000000`), so the chip never starts (`brcmf_sdio_htclk: HT
Avail timeout`) and there is no `wlan0`. Raspberry Pi's firmware-nonfree
(7edd4f5) adds CM0-specific names with `boardflags3=0x04000000`; Buildroot's
firmware package predates it, so `post-build.sh` derives
`brcmfmac43439-sdio.raspberrypi,0-compute-module.{txt,bin,clm_blob}`.
`S41wifi` runs wpa_supplicant with its configuration in
`/data/wpa_supplicant.conf`, and DHCP while associated.

The sound card switches the ES8389's inputs with the headphone jack: `PGAL
Select`/`PGAR Select` = `Line 1P`/`Line 1N` (the built-in microphone, on the
left channel) without headphones, `Line 2P`/`Line 2N` with them. M5Stack's
driver set the initial state before the codec's controls existed, so it
failed (`failed to set PGAL Select=Line 1P: -2`) and the ADC stayed on the
differential inputs until the jack changed; zerodeck patches it to apply the
state in `late_probe`
(`board/cardputerzero/patches/m5stack-cardputerzero-drivers/`). `zdctl
audio` checks the speaker-to-microphone path with a 1 kHz tone.

## Keyboard

The TCA8418 scans a 5x10 matrix. The driver keeps Shift, Fn (r4c2) and Sym
(r4c3) as sticky layer keys and swaps keymaps itself, so userspace sees plain
Linux keycodes. The Fn key reports `KEY_DVD` and Sym reports `KEY_CD`.

```
base   r0:  2   3   4   5   6   7   8   9   0   BACKSPACE
       r1:  Q   W   E   R   T   Y   U   I   O   P
       r2:  A   S   D   F   G   H   J   K   L   ENTER
       r3:  CTRL ALT Z  X   C   V   B   N   M   SPACE
       r4:  ESC SHIFT Fn Sym 1   ·   ·   ·   ·   TAB

Fn     r0:  F2 … F10, DELETE
       r1:  PLAYPAUSE PREV NEXT R T Y BRIGHTNESS− BRIGHTNESS+ F11 F12
       r2:  MUTE VOL− VOL+ UP G HELP SYSRQ HOME PGUP ENTER
       r3:  CTRL ALT LEFT DOWN RIGHT V INSERT END PGDN SPACE
       r4:  ESC SHIFT · · F1 · TAB
```

The Sym layer emits spare keycodes (for example `KEY_LEFTBRACE` for `!` and
`KEY_RIGHTBRACE` for `@`) that
`/usr/share/keymaps/tca8418_keypad_m5stack_keymap.map` maps to symbols.

## USB ports, Boot button and LEDs

From the V0.6.1 schematic and M5Stack's photos, confirmed on hardware
2026-11-28:

- **Device port:** the USB-C on the right side, below the red power slider
  (J1 `USBC_R`; M5Stack's docs call it USB-C2). It has 5.1 kΩ CC pull-downs,
  so USB-C to USB-C cables work. VBUS always feeds the charger, and the
  CM0's USB reaches it through an FSW7227 mux when the USB switch is in
  Slave.
- **The other USB-C** (J4 `USBC_L`, on the left beside USB-A) is output
  only: a downstream port of the GL852G hub with reverse-blocked VBUS. A PC
  plugged in there sees nothing and doesn't charge the device. The
  schematic names its nets `USBC2_*`, the opposite of the docs.
- **USB switch** (left side, between the left USB-C and USB-A): Slave is
  left/up (CM0 to the right USB-C); Host is right/down (CM0 to the hub,
  green LED on).
- **Boot button:** lower left side, next to the SYS STATUS LED. It grounds
  nRPIBOOT (CM0 pin 121) directly. Hold it while sliding power on to get
  `0a5c:2764 BCM2710 Boot`; a card with no boot files falls back to USB
  boot on its own. Then `rpiboot -d mass-storage-gadget64` (usbboot
  61c48266) exposes the microSD as a USB disk. The ROM's first interface
  claims to be mass storage: Linux's usb-storage binds to it, and its
  probing resets the device during rpiboot's transfer, which then hangs
  until a power cycle. Keep usb-storage off it with
  `options usb-storage quirks=0a5c:2764:i` in `/etc/modprobe.d` (zdctl also
  sets the quirk at runtime before it runs rpiboot).
- **LEDs:** red/green charge LED inside the right USB-C opening (lit
  whenever 5 V reaches that port, on or off); red SYS STATUS mirrors the
  CM0's ACT LED (dark in USB boot); green is on in Host mode. The three
  white key LEDs walk Aa, Fn, Sym while the M5IOE1 waits for Linux: they
  stop once the `m5ioe1` driver sets READY (register 0xB0).

The USB controller runs the Pi's `dwc_otg` driver, whose FIQ scheduler keeps
USB audio clean. The generic `dwc2` driver crackled, then stalled
isochronous transfers (`dwc2_hc_halt() Channel can't be halted`) until a
reboot. `dwc_otg` is host only, so zerodeck has no USB gadget, and Slave
only matters for USB boot.

## EXT header (2.54 mm, 14 pin)

SPI0 (CLK G11, MOSI G10, MISO G9, CS1 G7), I2C1 (G2/G3), UART (TX G14,
RX G15), GPIO 22/23/26, HAT_P0/P1, 5 V, GND. The serial console is on G14/G15
at 115200 baud.

## M5IOE1 registers

From M5Stack's drivers: UID 0x00, REV 0x02, then 16-bit little-endian pairs
for GPIO mode 0x03, out 0x05, in 0x07, pull-up 0x09, pull-down 0x0B, IRQ
enable 0x0D, IRQ polarity 0x0F, IRQ status 0x11, drive 0x13; ADC ctrl 0x15 /
data 0x16; PWM1-4 duty 0x1B-0x22 (bit 15 enable, bit 14 invert, 12-bit duty)
on PYG9/8/11/10; PWM frequency 0x25; reset 0x29 (key 0x3A).
