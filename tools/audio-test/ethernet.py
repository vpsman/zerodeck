"""Send 1200-byte numbered UDP datagrams in 60 bursts per second."""
import argparse
import socket
import struct
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("destination")
parser.add_argument("--port", type=int, default=43883)
parser.add_argument("--rate", type=int, default=10_000_000, help="payload bits/s")
parser.add_argument("--seconds", type=int, default=6)
args = parser.parse_args()
start = time.monotonic()
pattern = bytes(range(256)) * 6
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
    for seq in range(args.rate * args.seconds // 9600):
        burst = seq * 9600 * 60 // args.rate
        time.sleep(max(0, start + burst / 60 - time.monotonic()))
        offset = (seq + 4) % 256
        packet = struct.pack("!I", seq) + pattern[offset:offset + 1196]
        sender.sendto(packet, (args.destination, args.port))
