# The desk

`zerodeck-desk` is the on-screen interface on the 320x170 LCD, written in
Rust (`rust/crates/zerodeck-desk` and the `ui`, `input`, `terminal` and
`linux-display` crates). It uses the whole screen: no title or hint bars.

![Launcher](../rust/crates/zerodeck-desk/tests/screenshots/launcher.png)

In menus and the text viewer, use the printed arrows directly: F for Up,
Z for Left, X for Down and C for Right. The Fn arrows also work. In the
terminal, Wi-Fi and disk passphrase, date and timezone fields, these keys type letters.

| Screen | Keys |
|---|---|
| Launcher | `D` CodeDeck, `G` Moonlight, `T` Terminal, `W` Wi-Fi, `O` Tools, `V` VPN, `S` Settings, `P` Power; arrows and Enter |
| Terminal | Esc goes to the shell; Esc twice within 450 ms returns to the launcher and keeps the session. Shift+PgUp/PgDn scroll back. |
| Wi-Fi | Enter on Wi-Fi radio toggles it. `R` scans. Enter joins a network (asks for a passphrase on secured networks; Tab shows or hides it) or reconnects to a saved one. Enter on the connected network opens Disconnect, IP settings and Forget. Backspace or Delete, then Enter, also forgets a saved network. |
| Settings | Bluetooth, Audio output, Volume, Brightness, Microphone, VPN and Ethernet appear first. Below the divider, Display & sleep holds the dim, blank and sleep delays and HDMI resolution. Security holds Lock passcode, Auto-lock and Disk passphrase. System holds Local time, Timezone, Key repeat delay, Key repeat rate, Boot slot and About. |
| Settings controls | F/Z/X/C work as menu arrows. Use Up/Down to select, Left/Right to adjust a value and Enter to open a page or editor. Esc returns to the row you opened. |
| Tools | Select Files, Monitor, Ping or Traceroute with Up/Down and Enter. For Ping or Traceroute, type a host or IP address and press Enter. Esc stops the command and returns to Tools. |
| Monitor | CPU per core, RAM, SoC temperature, battery, uptime, largest processes |
| Files | Enter opens a directory or a text file; in the viewer, L pages up and M pages down (Up/Down and PgUp/PgDn also work); Esc goes back up, then returns to Tools from the root directory |
| Power | Lock, Sleep, Restart, Shut down; restart and shut down need a second Enter, Esc cancels |

On the Wi-Fi page, scroll past the network list to **Add network**. Enter the SSID, use Up or Down to choose WPA3 (the default), WPA2/WPA3, WPA2, or Open, press Enter, and select **Yes** for a hidden network. Tab shows or hides the passphrase. Confirm with Enter to save and try to join.

With a camera connected, **Scan QR** reads Wi-Fi sharing codes. Check the network name and security before pressing Enter to join. Esc cancels. WEP codes are unsupported.

Open **Settings → Ethernet** for the wired link, or **Wi-Fi → connected network → IP settings** for the current wireless network. The page shows the link state and current address. Open **DHCP lease** for the assigned address and prefix, router, DNS servers, domain, DHCP server, lease duration, time obtained and time remaining.

In **Mode**, use Left, Right or Enter to switch between DHCP and Static. For Static, enter an IPv4 address with its CIDR prefix. Gateway and space-separated DNS servers are optional. Choose **Save** to apply the profile within five seconds. Each Wi-Fi network has its own profile. Changing the wired address can interrupt an Ethernet session.

Disconnect keeps the saved network. Select it again to reconnect. The radio setting survives sleep and restart.

In Moonlight, select a host with Enter. Press A to add a host and type its
address. Enter the displayed PIN on the host, or press Esc to cancel. Select a paired host and press E to edit its address. Enter checks the new
address against the saved certificate. If the check succeeds, the host keeps its
pairing and the list refreshes. If the host is unreachable or its certificate
differs, press Enter to keep the address or Esc to revert. Keeping the address
preserves the original certificate. Backspace
or Delete opens the forget confirmation. Select Desktop or another app, or
resume or quit a running app. Hold Esc for one second on the handheld or press
Ctrl+Alt+Shift+Q to disconnect. Ctrl+Alt+L and the auto-lock timer lock both
displays. Unlocking reconnects to the running app.

Press **S** in the host picker for stream settings. Up and Down select a row.
Left and Right change it immediately. Esc returns to the hosts. Settings apply
to all hosts and persist in `/data/zerodeck/moonlight/settings` (0600).
The standalone client accepts the same options for one session, for example
`zerodeck-stream stream studio Desktop --size 1280x720 --fps 30 --bitrate 5000`.

| Option | Choices |
| --- | --- |
| `--size` | Auto uses the HDMI mode or 1280x680 on LCD alone. The HDMI plane scales a smaller explicit size to fill the monitor. The picker also offers 640x340, 1280x680, 1280x720, 1280x800, 1600x900, 1680x1050, 1920x1080 and 1920x1200. Both decoder dimensions are limited to 1920. |
| `--fps` | Auto (default) requests the selected HDMI refresh rate, or 30 fps on LCD alone. Choose 30 or 60 to override it. An existing saved rate still applies. |
| `--bitrate` | Auto scales with resolution and frame rate. Manual rates are in kbps, with 500 kbps steps in the picker up to 20000. |
| `--audio` | `device` (default), `host` or `mute`. Host and mute both silence the handheld. |
| `--sops` | Allow host game optimizations. Default off. |
| `--mouse` | Relative (default) or absolute desktop pointer position. |
| `--swap-alt-meta` | Exchange Alt and Meta on the host. Default off. |
| `--stats` | Show received and decoded fps, frame drops per interval, received video Mbps, decode latency and available RTT on the LCD and in the stream log. The log also records RTT deviation, host processing, queue depth, assembly-to-decoder time, LCD copy and HDMI presentation timing. Default off. |

Video uses the hardware H.264 decoder. With HDMI connected, decoded frames go directly to the monitor. The LCD shows “Streaming on HDMI”, the host name and the Fn+Tab hint. Optional stats update once a second. The LCD follows the desk dim and blank timers. While video goes to an HDMI monitor, the idle auto-lock and sleep timers wait, so the stream, Wi-Fi and the VPN stay up; Ctrl+Alt+L, Fn+Space and holding Tab still lock and sleep at once. Without HDMI, the hardware scaler sends video to the LCD at up to 30 fps. During playback the client checks for a monitor every three seconds and switches displays without renegotiating the stream size or frame rate.

While video plays on an HDMI monitor, press Fn+Tab to get the deck back. The
stream keeps the monitor, its sound, and any USB or Bluetooth keyboard and
mouse, which still go to the host. The LCD and the built-in keyboard return to
the desk, so the launcher, CodeDeck, the terminal and settings work as usual.
Open Moonlight again to find **Return to stream** and **End stream**; Esc
leaves that page with the stream still playing. Ctrl+Alt+Shift+Q on an
external keyboard also ends it. The key is offered only when the desk started
the stream or was running when it started, and only while the monitor shows
it.

A stream in the background holds off the idle auto-lock and sleep timers the
same way. Locking or sleeping the deck by hand stops the video and clears the
monitor for the lock screen; unlocking reconnects to the running app, still
in the background. If the monitor stays disconnected for 30 seconds, the
background stream ends and the host app keeps running.

Under **Settings → Security → Disk passphrase**, enter the current passphrase, then type the
new passphrase twice. Use at least eight printable ASCII characters. Spaces count.
Tab shows or hides the field. Esc cancels before submission. Wait for
“Passphrase changed” before using the new passphrase at boot.

Press Ctrl+Alt+L or choose **Power → Lock** to lock both displays.
Press Fn+Space, hold Tab for a second, or choose **Power → Sleep** to sleep immediately, including from CodeDeck or Moonlight. Sleep locks the desk, turns off both displays and wireless radios, and sets the CPU governor to powersave. Ethernet and USB networking stay up. The host app keeps running.
A quick tap of Tab still types Tab; it goes through when the key is released, and holding it no longer repeats.
Wake the LCD with any key, then enter the passcode on the handheld or a USB keyboard.
With no passcode set, press Enter. Boot starts at the desk after disk unlock.

Under **Settings → Security → Lock passcode**, enter 4 to 128 printable characters twice. Spaces, symbols and case are preserved. To change or
remove an existing passcode, enter the current passcode first. Submit an empty new passcode
twice to remove it. A successful unlock upgrades an older numeric PIN to Argon2id. Four wrong attempts start a 30-second delay. A fifth wrong
attempt locks the passcode out, here and in Settings: the lock screen shows "Too many attempts. Shut down to
unlock." Switch the device off. The count lives in `/run`, so a reboot clears it, and booting asks for the disk
passphrase. The delay counts time since boot, so changing the clock does not shorten it.

Held keys repeat, Backspace and the arrows included: by default the first repeat comes after 400 ms, then 25 per second. Settings → System → Key repeat delay (150–1000 ms) and Key repeat rate (5–50 per second, or Off) tune it; the change applies at once, for every app, and is kept in `/data/zerodeck/desk.conf`.

Settings → System → Boot slot shows the A/B slot that is running. Enter shows the other slot's release; confirming makes that slot the default and restarts into it (`zerodeck-update switch`). There is no trial boot: the device keeps booting the other slot until you switch back or install an update. Only a slot that has been committed (came up healthy after an update) can be chosen; an update that hasn't passed its trial boot, one that was rolled back, or one interrupted part way is refused. Each switch is recorded in `/data/log/boot.log`.

Settings → Audio output and Settings → Microphone each have a Stream priority
row. Select a route with Up or Down and move it earlier with Left or later
with Right. On the playback page, Enter toggles Speaker fallback (off by
default). The deck saves changes for the next stream. Playback starts with
jack, Bluetooth, USB-C, then the optional speaker. Automatic capture skips
the manual-only jack mic and tries Bluetooth, USB-C, then the built-in mic.
Select an individual device on the parent page to override the order.

Brightness, volume and mute keys work outside the lock screen. So do the volume and mute buttons on headsets (Bluetooth or USB) and external keyboards. During a Moonlight stream, play/pause, next, previous and stop go to the host, and volume stays on the device. The screen dims after 45 s
and blanks after 120 s. The default auto-lock and sleep delays are 5 and 15 minutes. In Settings use Left and Right to adjust each delay. Auto-lock and sleep each support Never. The configuration keys `dim`, `blank`, `auto_lock` and `sleep` are in seconds. Zero disables auto-lock or sleep.

Settings live in `/data/zerodeck/desk.conf` and the timezone in
`/data/zerodeck/TZ`, so updates keep them. Wi-Fi goes through
wpa_supplicant's control socket; `S41wifi` runs wpa_supplicant (saved
networks in `/data/wpa_supplicant.conf`). `zerodeck-net` applies DHCP or the saved static profile when a link connects.

On a PC, `cargo run -p zerodeck-desk -- --screenshot DIR` (in `rust/`)
renders every screen with fixed readings; `cargo test` compares them with
`rust/crates/zerodeck-desk/tests/screenshots/`.

## HDMI

The desk reads the monitor's EDID over DDC and reprobes the connector every
three seconds while it owns HDMI. Auto uses the preferred timing when vc4 can
drive it. Above the 162 MHz pixel clock limit, Auto favors the panel's aspect
ratio, then resolution and proximity to 60 Hz. Settings cycles through Auto
and the feasible resolutions. If a monitor does not answer DDC, Auto tries
1080p60 first and Settings offers the fixed fallback list. Moonlight uses the same HDMI timing as the desk. It fits the video to the full monitor, preserving the stream aspect ratio.

The unlocked HDMI screen shows the local time, date and "No stream", unless a
background stream has the monitor. Locking
replaces it with the passcode or unlock prompt. Both screens draw at the selected
HDMI resolution with the same centered layout and mint palette as the LCD.

Settings → Bluetooth shows the radio and nearby or paired devices. Select
Power or Scan nearby with Enter. Scans last 12 seconds. Enter on a device
pairs and connects it, disconnects it, or reconnects it. At a BlueZ prompt
compare the passkey and type yes or no, or enter the requested PIN.
Esc cancels pairing. Backspace or Delete, then Enter, forgets a pairing.

In Audio output, Enter selects a device for all apps. The star marks the
current route. Left and Right change the highlighted device's volume by 5%.
Automatic output prefers the newest connected USB or Bluetooth output.
Select Test sound and press Enter
to play two notes on the active output. The built-in row shows speaker or
headphones as you unplug or insert a 3.5 mm plug.

In Microphone, select a source with Enter. Configure the destination before
turning VBAN send on, or leave Host blank to send to the active Moonlight
host during a stream. See [Audio](audio.md) for the receiver setup.

Under **Settings → VPN**, select a server with the arrows and press Enter to
connect or disconnect it, change auto-connect, or remove it. Removal asks for
confirmation. Connected rows show the newest peer handshake and total received
and sent across peers. Esc returns to the previous screen.

Choose **Add server** to enter interface and peer settings. Press Enter on a
field to type, Backspace to erase, and Enter to keep the value. Esc cancels
the field edit. **Generate private key** displays the client public key to
register on the peer. You can read it again from the saved server's menu.
Expand **AmneziaWG** for obfuscation settings.

Choose **Import file** for a wg-quick or awg-quick config or a PNG/JPEG QR
image in `/data/home/deck/vpn/` owned by deck. **Scan QR code** reads a
config from the built-in camera or a USB webcam. The built-in camera opens
first when present and shows a colour preview. Centre the whole code. For a monitor, enlarge the code on screen and
step back until its edges look sharp. Press Tab to switch cameras or Esc to close the preview
and stop capture. Both imports open
the editor. **Save server** validates the config and removes the dropped file
after a successful import. Cancelling leaves the source file in place.
**Edit server** opens a saved config. If it is connected, choose **Reconnect
now** to apply the change, or **Later** to keep the current connection.

For built-in camera diagnostics, root can create the flag with
`install -m 600 /dev/null /run/zerodeck-qr-dump`. While it exists, the
scanner keeps up to ten frames in the root-only `/run/zerodeck-qr/` directory.
Each slot contains packed RAW10, full-resolution 8-bit grayscale, and a
metadata file written last with the dimensions, RAW stride, sensor control
readings at dequeue, decode result and elapsed milliseconds. Images can
contain the VPN private key. Remove the flag, close the scanner, and delete
the capture directory after diagnosis.

Auto-connect brings a server up at boot. Connecting a full tunnel replaces any
active full tunnel; split tunnels can stay connected alongside it.

From a root shell, `zerodeck-vpn genkey` generates a client private key. Pipe
a private key into `zerodeck-vpn pubkey`, or use `zerodeck-vpn pubkey NAME` to
read a saved server's client public key. `zerodeck-vpn show NAME` prints its
complete config, secrets included, and requires root. `import NAME --new`
refuses an existing name; `import NAME --replace` updates an existing server
from standard input.
