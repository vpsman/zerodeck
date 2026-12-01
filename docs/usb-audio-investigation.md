# USB headset discontinuities on CardputerZero

On 1 December 2026, eight rounds tested whether the Raspberry Pi CM0 could
sustain clean USB headset playback and microphone capture during a real
Moonlight session while wired Ethernet still delivered correct bytes.
No tested configuration met all three goals repeatedly. Lower frame rate
sometimes bought a clean 20 seconds. A repeat on the same settings could
fail in under a second.

## Hardware and observations

The USB headset and r8152 wired Ethernet adapter share the downstream
dwc_otg host controller. The headset needs isochronous service every
125 microseconds in both directions. The controller uses internal DMA.
Its capability bits rule out the driver's descriptor-DMA mode, and its
DMA burst-size parameter affects only external DMA. The ES8389 connects
independently and provides the reference microphone. H.264 decode uses
V4L2. DRM imports the NV12 capture buffers for HDMI presentation. CPU
copies, the decoder, scanout and the USB controller all use system memory.

An earlier investigation observed corrupted Ethernet payload with hardware
receive checksums enabled. Eight-byte-aligned words matched payload from
about 416 bytes earlier. Packet captures contained bad TCP checksums.
Later rounds did not reproduce that signature. A UDP receive drop, an SSH
disconnect and a verified byte mismatch are different outcomes. Matching
hashes cover the transfers that completed.

## Measurement

The first screen fitted a 1 kHz sine in 10 ms windows. Room sound also
changes the fit. Later rounds played a 4.3/5.7 kHz pilot through the USB
earpiece at 40% and recorded at 48 kHz. A timing step must change phase
at both frequencies. Contiguous flags count once. The live USB threshold
was 0.32 radians. Low-amplitude windows are weak and cannot establish
clean playback. The ES8389 reference used 8× numerical gain and a local
phase-slope check because its apparent pilot frequency drifted.

The USB mic heard playback through the suspect capture path. The second
mic heard the same earpiece independently. A step at both mics implicates
playback. A USB-only step during clean reference coverage implicates
capture. A reference that never acquired cannot distinguish the two.
In round 3 a shared step landed at 2.660 and 2.658 seconds in the raw
files. The independent tracker used a 3 ms Hann window every millisecond.
Added room noise at 200 PCM counts RMS on USB and 20 on the reference
gave zero events, then four injected four-sample jumps registered on both.

Stop playback on the third event on either channel. First screen for
three seconds after acquisition, then confirm for twenty. Even one event
fails acceptance. Count weak and missing windows explicitly. Early-stop
times reject configurations but cannot rank their long-run glitch rates.

Check the remote end of the SSH microphone tunnel with the same pilot.
That measurement includes playback, capture and transport. Confirm active
decode and HDMI updates during real sessions. For isolated tests, verify
completed frames or flips. Keep unverified replays out of the results.
The memory load alternates two 8 MiB buffers. Ethernet checks use numbered
patterned UDP bursts and random data hashed by the receiving endpoint over
SSH. Observe carrier, wired byte counters and the stream before and after.
The [bench tools](../tools/audio-test/README.md) include controls and rerun commands.

## Results by round

1. **USB scheduling.** Over the central ten seconds, the initial dirty
   build had 672 distorted windows out of 1,000 and 574 phase jumps.
   Dedicated interrupts, scheduling changes and longer capture requests
   reduced those counts to 24 and 35 in the best run. Late microframe
   recovery off/on gave 86/429 distorted windows. Traces showed frame
   overruns in both directions. All 16 concurrent 24 MiB SSH transfers
   matched, 192 MiB each way. A programmed-I/O trial lost wired access.
2. **End-to-end microphone.** The dual-tone detector survived the recorded
   noise control and caught injected steps every 700 ms. During 1080p60
   with device audio the SSH receiver hit three events at 500 ms with
   dedicated interrupts, affinity, performance governor and longer capture
   requests. Adding two busy loops gave 190 ms. Requesting S16 and
   1024-frame periods/headroom gave 100 ms. A 48 MiB inbound hash matched.
3. **Separate playback and capture.** Both shared and USB-only events
   occurred. VBAN alone hit three USB events at 170 ms. Evenly spaced
   UDP up to 10 Mbit/s passed short screens, but bursts reproduced the
   fault with intact payload. At 1080p60 device audio failed at 120 ms
   with VBAN and 180 ms without it. Muting audio and stopping VBAN
   delayed cutoff to 2.84 s. Even 640×340 at 30 fps and 500 kbit/s failed.
   A 10 Mbit/s PHY, fixed stock clocks, disabled RX aggregation, 720p
   scanout, a dedicated CPU3 polling loop and longer aligned transfers
   all left failures. Direct ALSA bypass passed idle for 20 s but reached
   three USB events at 2.14 s under decode and presentation.
4. **Buffers and threaded handlers.** Locked/awake idle screens passed
   with several governors and graph quanta of 256, 1024 and 2048 frames.
   Two CPU spin workers passed a short run. Memory copy hit three USB
   events at 0.25 s. Disabling USB audio low-latency mode failed at idle.
   A 512-frame ALSA period with 1024 frames of headroom failed at 0.08 s.
   Mmap with 1024-frame periods and period interrupts passed idle but
   failed under copy at 0.05 s. FIFO threaded handlers on separate cores
   failed idle confirmation at 7.63 s. Putting both on CPU3 still gave an
   event. Direct ALSA plus usbmon saw three capture packet errors in
   22,976 packets and one playback error in 17,286. Tracing clocks were
   not aligned with the acoustic recordings.
5. **Clocks and scanout.** At stock 450/400 MHz SDRAM/core and 1080p60,
   copy-load cutoffs ranged from 0.27 to 1.78 s. At 500/450 MHz they
   were 0.85 and 0.57 s. Halving the HDMI pixel clock from 148.5 to
   74.25 MHz at 720p60 gave 0.74 and 0.08 s overclocked, 0.15 and
   0.18 s stock. Neither trial throttled during the short thermal sample.
   Framebuffer blanking did not establish that scanout had stopped.
6. **Interrupt route and compressed input copy.** Sampling the USB frame
   counter later under lock still failed at 0.72 and 0.98 s with rotating
   interrupts. Fixing the shared peripheral parent to isolated CPU3 moved
   IRQs 51 and 74 there. Two short ondemand copy screens passed, but the
   reference reached three at 10.32 s with 5.30 s weak. Performance gave
   one event on each mic in 20 s. Directly copying compressed fragments
   into a V4L2 input slot removed 3,129,387 staging bytes per replay and
   reduced mean user-mode CPU bus accesses by 18.4%. This excludes kernel
   and DMA traffic. Both paths still failed under copy load. Raising USB
   AXI priority from 13 to 15 lost wired access before readback.
7. **Isolation and AXI follow-up.** The direct-copy replay again avoided
   all staging bytes and averaged 10.1% fewer user-mode bus accesses.
   This optimization stayed on the branch. Full dynticks and workqueue
   isolation reduced sampled timer interrupts on CPU3 from about 175/s
   to 18/s across different workloads. The shared parent still delivered
   other peripheral interrupts. One stock-tick comparator passed 20 s of
   memory load, then failed real 1080p60 at 2.13, 0.13 and 0.11 s.
   The remote microphone hit three events in 200 ms. A simultaneous
   48 MiB inbound hash matched. Raising AXI priority just one step to
   14 again lost Ethernet. On-card readback confirmed the change and a
   timed restore to 13. ARP still failed until reboot. Logs showed headset
   clock timeouts and an adapter TX watchdog. Neither raised setting
   yielded an acoustic score. Leave AXI priority at its default.
8. **Frame rate, VBAN and isolated components.** With IRQs verified on
   CPU3 and normal 1080p60 HDMI scanout, the production matrix below
   used a 10 Mbit/s target. At 30 fps both initial paired and remote
   microphone confirmations passed. Fresh-boot paired repeats had
   unconfirmed reference flags. With normal stats-off settings both
   failed on USB. At 2 Mbit/s, once-clean 30 fps tests also failed on
   repeat. At 60 fps, presenting alternate frames failed at 2.02 s and
   dropping bitrate to 1.5 Mbit/s failed at 1.65 s. Threaded NAPI and
   steering RX work off CPU3 left failures at both frame rates.

| Stream | VBAN | Initial paired result | Remote mic, 20 s | Inbound 48 MiB | Stats-off repeat |
|---|---|---|---|---|---|
| 1080p60 | On | Third USB event at 0.12 s | Gated | Gated | |
| 1080p60 | Off | Third USB event at 0.12 s | Gated | Gated | |
| 1080p30 | On | Clean 3 s and 20 s | Clean | Two disconnects, no digest | Third USB event at 0.81 s |
| 1080p30 | Off | Clean 3 s and 20 s | Clean | Matched | Third USB event at 2.82 s |

In the last component series, standalone VBAN hit three USB events at
2.89 s. Stream audio plus VBAN without video hit three reference events
at 1.25 s. Real receive plus decode without presentation passed one
20 s run. Repeated local IDR decode without presentation hit three USB
events at 0.60 s, decode plus HDMI at 0.69 s, flips between two predecoded
buffers at 0.57 s, and 10 Mbit/s Ethernet in 60 bursts/s at 0.91 s.
All 6,250 datagrams arrived in order with correct bytes. The local tests
verified decoded frames or completed flips. The reference had not acquired
at cutoff. Repeated IDRs and real inter-coded video exercise different
loads. Any one of several workloads can disturb USB audio.

## What to measure next

Correlate per-packet USB error status, microframe scheduling and acoustic
step times on one timebase. Use short trace captures and repeat without
tracing to measure its cost. Compare evenly paced and burst traffic at
the same payload rate while holding decode and presentation fixed.
Measure memory traffic outside userspace if hardware counters permit it.
The existing replay counters cannot distinguish DMA contention from a late
controller service deadline. Use independent capture on every repeat and
retain weak-window counts. For Ethernet, repeat the earlier RX checksum
comparison with receiver-side payload hashes and captures at both ends.
Only a byte-level reproduction can connect that observation to this fault.
