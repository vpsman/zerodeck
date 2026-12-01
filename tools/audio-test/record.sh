#!/bin/sh
set -eu
: "${USB_SINK:?set the USB PipeWire node name}"
: "${USB_SOURCE:?set the USB PipeWire microphone node name}"
: "${REFERENCE_PCM:?set the independent ALSA capture PCM}"
case "$USB_SINK" in alsa_output.usb-*) ;; *) exit 2 ;; esac
case "$USB_SOURCE" in alsa_input.usb-*) ;; *) exit 2 ;; esac
: "${1:?usage: record.sh pilot.wav NEW_DIRECTORY [WINDOWS]}"
mkdir "${2:?supply a new recording directory}"
wpctl inspect @DEFAULT_AUDIO_SINK@ | grep -Fq "node.name = \"$USB_SINK\""
wpctl get-volume @DEFAULT_AUDIO_SINK@ | awk '{ok=($2 > 0 && $2 <= 0.50 && NF == 2)} END {exit !ok}'
children=
cleanup() {
    for pid in $children; do kill "$pid" 2>/dev/null || true; done
    wait || true
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
props='{ node.dont-fallback = true node.dont-reconnect = true }'
pw-record --target "$USB_SOURCE" -P "$props" --rate 48000 --channels 1 --format s16 - >"$2/test.usb" &
children=$!
arecord -q -D "$REFERENCE_PCM" -t raw -c1 -r48000 -f S16_LE "$2/test.ref" &
children="$children $!"
sleep 1
pw-play --target "$USB_SINK" -P "$props" "$1" &
children="$! $children"
./pair "$2/test.usb" "$2/test.ref" "${3:-300}"
