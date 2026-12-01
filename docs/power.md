# CardputerZero battery power

The GL852G hub and its onboard Ethernet adapter sit behind the CM0's DWC2
controller in Host mode. With a cable linked and the adapter awake, DWC2
delivers about 8,000 interrupts per second even on an idle desk. The
Ethernet adapter uses the r8152 driver. With no cable linked, the adapter
runtime-suspends, the hub suspends too, and the interrupts stop. Plugging
in a cable wakes the adapter by itself: the link and its DHCP address come
back as quickly as with the adapter awake.

With a cable linked, the adapter stays awake. Suspending between packets
saves the same power, but the adapter sometimes needed a USB reset to
resume, and after one reset the link stayed down until it was
re-enumerated.

The udev rule matches the Ethernet adapter's USB ID, sets its idle delay
to 200 ms and allows runtime suspend. `zerodeck-net` switches the policy
to `on` while the cable is linked and back to `auto` when it is
unplugged. The hub and root hub already select automatic power
management. Each attached keyboard, headset and other peripheral keeps
its own driver's policy.
A busy network or another active USB device can keep the controller awake.

## Battery measurements

These numbers come from the earlier policy, which also suspended the
adapter with a cable linked. They show what suspending the adapter saves.
That saving now applies while no cable is linked; that state has not
been measured separately.

The board ran on battery with the USB switch at Host, Ethernet linked,
HDMI disconnected and the scanner closed. The home screen used brightness
40/100. Blank used the desk backlight power control. Sleep used Fn+Space.

| Desk state | Battery power, before → after | Discharge current | Estimated full runtime |
|---|---:|---:|---:|
| Screen on, 40/100 | 1.296 → 0.928 W | 343 → 245 mA | 4.8 → 6.7 h |
| Screen blank | 1.186 → 0.821 W | 314 → 217 mA | 5.3 → 7.6 h |
| Fn+Space sleep | 1.177 → 0.805 W | 312 → 213 mA | 5.3 → 7.7 h |

Each cell averages two 24-sample blocks on the same firmware. The test
alternated the original USB policy (`on`) and the shipped policy
(`auto`, 200 ms) and sampled the BQ27220 once per second. Power is the
mean of the simultaneous voltage and discharge-current products. Runtime
uses a 1,685 mAh pack and the overlay's 3.7 V design voltage
(6.23 Wh). Traffic, battery condition and the mix of screen states affect
runtime. The two screen-on baseline blocks spanned 1.269–1.322 W, the
widest spread in the experiment.

The desk's main thread made about half a voluntary context switch per
second on the home screen and none during the sleep samples. The USB IRQ
rate fell from about 8,000/s to 90–293/s in sleep. Interrupts count
requests serviced by the CPU, and do not measure time in an idle state.

With one small SSH write per second during sleep, a 2 s autosuspend delay
kept the controller (then on the dwc2 driver) busy at 8,000 IRQ/s and 1.177 W. The 200 ms delay
gave 2,816 IRQ/s and 0.942 W. Returning to 2 s restored 1.177 W.
Software removal and reauthorization of the adapter restored carrier,
IPv4 and the 200 ms policy. An 8 MiB Ethernet transfer and built-in
audio loopback passed. Physical cable removal, Slave mode, HDMI playback
and external USB peripherals were outside this remote measurement.

## Where the idle power goes

With the cable connected and the display dark, unbinding just the Ethernet
driver gave 1.139 W. DWC2 still delivered about 8,000 interrupts per second.
Unbinding DWC2 gave 0.822 W and stopped those interrupts, but also removed
Ethernet and all other USB devices. About 0.8 W still fed the rest of the
board. The fuel gauge cannot resolve individual rails or distinguish SoC
power from RAM, powered peripherals and converter losses.

With the scanner closed, the IMX219 and Unicam reported suspended. With
HDMI disconnected, the HDMI and V3D devices reported suspended and the
firmware measured a zero V3D clock. Unloading the IMU and IR drivers,
stopping audio, blocking the radios and switching to the powersave CPU
governor each moved the earlier board measurements by at most about
20 mW. The kernel uses tickless idle. Linux exposes no cpuidle driver
or system suspend state on this image. Desk sleep blocks waiting for
input, blanks the LCD, blocks the radios and selects the powersave governor.

Three separate A/B trial boots tested firmware settings. In desk sleep
with Ethernet forced awake, the stock firmware ran ARM at 600 MHz,
VideoCore at 250 MHz and the core rail at 1.250 V. The stock sleep
reference was 1.178 W. The firmware still ran ARM at 600 MHz with
`arm_freq_min=300`. With `core_freq_min=200`, VideoCore reached 200 MHz
and the board drew 1.167 W. With stock clocks and `over_voltage_min=-1`,
the rail reached 1.225 V and the board drew 1.168–1.169 W. Both differences
were below the roughly 20 mW comparison threshold. The shipped image uses
stock clock and voltage settings.

The backlight also matters. With USB held awake, full brightness drew
1.371 W and blanking drew 1.177 W. The M5IOE1 channel 3 registers showed
full duty and enable at full brightness, then the enable bit cleared
during blank. Unblank with `bl_power=0` before testing brightness levels.
A write to `brightness` alone can leave a previously blanked backlight off.

The SD card already allows runtime PM. Keeping it active gave 1.175 W.
Reducing its autosuspend delay from 3 s to 200 ms let it enter runtime
suspend and gave 1.176 W in the same setup. The image keeps the existing
SD policy.
