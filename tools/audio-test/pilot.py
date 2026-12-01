"""Generate clean or four-sample-step controls at 48 kHz."""
import argparse
import array
import math
import wave

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("wav")
parser.add_argument("--jumps", action="store_true")
args = parser.parse_args()
cycle = [int(sum(8000 * math.sin(math.tau * hz * i / 48000)
                 for hz in (4300, 5700))) for i in range(480)]
with wave.open(args.wav, "wb") as out:
    out.setparams((1, 2, 48000, 0, "NONE", ""))
    for window in range(2400):
        shift = 4 * (window // 70) % 480 if args.jumps else 0
        out.writeframes(array.array("h", cycle[shift:] + cycle[:shift]).tobytes())
