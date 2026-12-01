"""Cross-check pilot phase steps offline with 3 ms Hann windows at 1 ms spacing."""
import argparse
import array
import cmath
import math
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("pcm", type=Path)
parser.add_argument("--reference", action="store_true")
args = parser.parse_args()
samples = array.array("h")
samples.frombytes(args.pcm.read_bytes())
window = [0.5 - 0.5 * math.cos(math.tau * i / 143) for i in range(144)]
power = []
phases = [[], []]
bases = [[w * cmath.exp(-1j * math.tau * hz * (i - 72) / 48000)
          for i, w in enumerate(window)] for hz in (4300, 5700)]
for start in range(0, len(samples) - 143, 48):
    block = samples[start:start + 144]
    amplitudes = []
    for hz, basis, phase in zip((4300, 5700), bases, phases):
        z = sum(x * b for x, b in zip(block, basis))
        amplitudes.append(abs(z) / sum(window))
        angle = cmath.phase(z) - math.tau * hz * start / 48000
        last = phase[-1] if phase else 0
        phase.append(last + math.remainder(angle - last, math.tau))
    power.append(min(amplitudes) * (8 if args.reference else 1))
lock = next((k for k in range(480, len(power) - 5) if min(power[k:k+6]) >= 42), None)
if lock is None:
    raise SystemExit("pilot did not acquire")
coverage = 0
last_flag = -100
events = []
for k in range(lock + 14, min(len(power) - 14, lock + 3000)):
    if min(power[k-10:k+11]) < 24:
        continue
    jumps = []
    for phase in phases:
        before = (phase[k-3] - phase[k-10]) / 7
        after = (phase[k+10] - phase[k+3]) / 7
        if abs(before - after) > .055:
            break
        jumps.append(math.remainder(phase[k+3] - phase[k-3] - 3*(before+after), math.tau))
    if len(jumps) == 2:
        coverage += 1
        if min(map(abs, jumps)) > .47:
            if k - last_flag > 7:
                events.append(k - lock)
            last_flag = k
print("acquisition_ms", lock, "coverage_ms", coverage, "event_ms", events)
