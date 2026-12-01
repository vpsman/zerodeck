# USB audio bench

Build on Linux, using the board toolchain for the three programs that run on
the deck. Run the Python tools on the workstation. The PCM format is
little-endian mono signed 16-bit at 48 kHz.

```sh
${CC:-cc} -O2 pair.c -lm -o pair
${CC:-cc} -O2 copy-load.c -o copy-load
${CC:-cc} -O2 receiver.c -o receiver
python3 pilot.py clean.wav
python3 pilot.py --jumps jumps.wav
```

Place the USB earpiece beside both microphones. Set the USB headset to
40% and keep the speaker silent. Select the USB sink as default. Export
USB_SINK and USB_SOURCE with the full USB node names from
`wpctl status -n` and REFERENCE_PCM with the independent codec capture PCM
(e.g. `plughw:ES8389Audio`). Use the deck's PipeWire runtime directory.
Run the following on the deck in a writable directory containing the tools
and pilot. Each output directory must be new.

```sh
./record.sh clean.wav idle 300
./record.sh jumps.wav positive 300
./record.sh clean.wav confirmation 2000
```

The recorder targets the named USB nodes explicitly. Channel 0 is USB,
channel 1 is the reference. Event three on either channel ends playback.
A clean screen requires both channels to acquire, all requested windows,
zero events and zero weak windows. The positive control should fail.
Copy the raw recordings to the workstation and run
`python3 tracker.py idle/test.usb` and
`python3 tracker.py --reference idle/test.ref` for the independent
first-three-second check. Keep the two acquisition times with the scores.
For a noise challenge, mix recorded ambient PCM into idle recordings at
200 counts RMS on USB and 20 on the reference. Compare noise alone with
the same mix containing four-sample advances every 700 ms.

Run `./copy-load` alongside a fresh capture and terminate it after the take.
It alternates copies between two 8 MiB buffers. For burst RX, start
`./receiver "$DECK_LAN_ADDRESS" 43883 6250` on the deck. Within ten seconds
start `python3 ethernet.py "$DECK_LAN_ADDRESS"` on the workstation. The
defaults send six seconds of 10 Mbit/s traffic grouped into 60 bursts/s.
The receiver checks count, sequence and every payload byte. For other rates
use the expected packet count floor(rate × seconds / 9600).

Run `./hash.sh "$SSH_DESTINATION"` on the workstation during a real stream.
Verify wired RX counters rise and the same client continues decoding and
presenting after the transfer. Record a disconnect as an incomplete test.
Compare paired acoustic and remote microphone scores separately.
