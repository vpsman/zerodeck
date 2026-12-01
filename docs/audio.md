# Audio

The desk, CodeDeck and Moonlight play through ALSA default into the
system PipeWire server. WirePlumber remembers default nodes and software
volume in /data/zerodeck/audio-state. BlueZ keeps pairing keys in
/data/bluetooth. The ES8389 switches its speaker and jack in the kernel.
In Audio output, press Enter on a headset’s profile row to cycle through
Music, Headset and Automatic. Each headset remembers its own choice.
Music (the default) uses stereo A2DP and hides the headset mic. Headset
uses HFP for calls and exposes the mic. Automatic exposes the mic but
keeps A2DP playback until an app records from it, then restores stereo
after capture stops. After repeated controller stalls during a call, the
watchdog selects Music for the affected headset. “Music (call failed)”
lets you retry Headset with Enter. The row shows the active profile and codec.

The CM0 uses the Type 1YN Bluetooth firmware revision 0071.0017 and CVSD
for headset calls. The board-specific firmware filename lets the kernel
load it on each UART reset. [Murata firmware source](https://github.com/murata-wireless/cyw-bt-patch/blob/b7224044a019cf022027dc0903058cf2551d80ec/CYW4343A2_001.003.016.0071.0017.1YN.hcd)

USB devices need the USB switch at Host. The controller runs the Pi's
`dwc_otg` driver: the generic dwc2 driver crackled with USB audio, then
stalled it until a reboot.

In Host mode, the USB-A and left USB-C ports accept class-compliant USB
headsets, microphones and DACs. Automatic output and Automatic input each
prefer the most recently connected USB or Bluetooth card with an available
endpoint in that direction. A microphone-only device leaves playback alone.
Choose a device in either menu to remember it across reconnects. Choose
Automatic in that menu to clear the preference. USB cards use the normal
ALSA hardware mixer when available. Only the ES8389 forces software volume.

During Moonlight streams USB-C audio can glitch on this board. Playback
defaults to the 3.5 mm jack, Bluetooth, USB, then the optional speaker.
Speaker fallback is off by default. Automatic capture uses Bluetooth when
the selected headset profile provides a microphone, then USB, then the
built-in mic. Each direction has its own Stream priority menu. An explicit
available device takes precedence over that order.

The board reports plug insertion through one GPIO. The ES8389 machine
driver selects line 2 on insertion and line 1 on removal. The codec exposes
no mic-load measurement or headset-button event to distinguish a headset
from plain headphones. The Mic Jack Switch is a routing control. A quiet
recording alone cannot establish that a microphone is connected. During a
stream, automatic mode keeps the codec on the internal mic even with a
plug inserted. To use a headset microphone, insert the headset and select
Headset jack mic in Settings. Reselect a jack mic or speaker saved by an
older desk once so the deck can remember the physical port. Normal automatic routing resumes on exit. See the
[USB audio investigation](usb-audio-investigation.md).

Settings → Microphone sends the selected input as 48 kHz mono 16-bit PCM.
VBAN uses outbound UDP. Allow incoming UDP on the receiver from the
handheld on the selected port. GameStream carries playback separately.
An explicit host receives audio while VBAN send is on, including outside
Moonlight. A blank host follows the active stream. Turn VBAN send off to
stop capture. The settings survive updates in /data/zerodeck/vban.conf.

## Linux host

Install the PipeWire VBAN receive module supplied by your distribution.
Create ~/.config/pipewire/pipewire.conf.d/zerodeck-mic.conf with the
following content. Replace 0.0.0.0 with the receiver's LAN address to
listen on one interface. Match the port and stream name set on the desk.

```
context.modules = [
  { name = libpipewire-module-vban-recv
    args = {
      source.ip = "0.0.0.0"
      source.port = 6980
      stream.rules = [
        { matches = [ { sess.name = "zerodeck" } ]
          actions = { create-stream = {
            stream.props = {
              media.class = "Audio/Source"
              node.name = "zerodeck-mic"
              node.description = "zerodeck microphone"
            }
          } }
        }
      ]
    }
  }
]
```

Run `systemctl --user restart pipewire`. Start the sender, then select
zerodeck microphone as the recording input in your application.

### Over SSH

When a firewall drops VBAN's UDP, pull the microphone over SSH instead.
`zerodeck-mic` writes the input VBAN would send as raw 48 kHz mono S16_LE
PCM to stdout. The deck account may run it without a password: PipeWire
runs as root, and the sudo rule allows this command only. It needs SSH
access to the deck with a key in the deck account. On the host, with
PipeWire's PulseAudio server:

```
pactl load-module module-pipe-source source_name=zerodeck-mic \
    file="$XDG_RUNTIME_DIR/zerodeck-mic" format=s16le rate=48000 channels=1 \
    source_properties=device.description=zerodeck-microphone
ssh "$SSH_DESTINATION" zerodeck-mic > "$XDG_RUNTIME_DIR/zerodeck-mic"
```

Select zerodeck-microphone as the input. Stop ssh to stop recording. TCP
adds some latency and jitter compared to VBAN.

## Windows host

Open VBAN in Voicemeeter Banana and turn VBAN on. Enable an Incoming
Stream with the handheld's source IP, stream name zerodeck and port 6980.
Assign it to an unused input strip and enable B1 on that strip. Select
Voicemeeter Out B1 as the application's recording device. The receive
indicator should turn green when packets arrive.
[Voicemeeter Banana manual](https://vb-audio.com/Voicemeeter/VoicemeeterBanana_UserManual.pdf)
