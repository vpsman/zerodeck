-- lua tools/tests/stream-audio.lua (from the repository root)
local hooks, timers, files = {}, {}, {}
function SimpleEventHook(h)
  hooks[h.name] = h.execute
  return {register = function() end}
end
function Constraint(c) return c end
function EventInterest(i) return i end
GLib = {access = function(path) return files[path] end}
Core = {timeout_add = function(_, f) table.insert(timers, f) end}
local scans = 0
Plugin = {find = function() return {call = function() scans = scans + 1 end} end}
Json = {Raw = function(pin) return {parse = function() return {name = pin} end} end}
dofile("board/cardputerzero/rootfs-overlay/usr/share/wireplumber/scripts/zerodeck-external-audio.lua")

local cards = {
  usb = {["device.bus"] = "usb"},
  bt = {["device.api"] = "bluez5"},
  codec = {["device.name"] = "alsa_card.es8389"},
}
local function select(kind, available, pin)
  local nodes = {}
  for _, name in ipairs(available) do
    table.insert(nodes, {["node.name"] = name, ["device.id"] = name,
      ["media.class"] = kind == "audio.sink" and "Audio/Sink" or "Audio/Source"})
  end
  local devices = {lookup = function(_, c) return {properties = cards[c[1][3]]} end}
  local metadata = {lookup = function() return {find = function() return pin end} end}
  local source = {call = function(_, _, t) return t == "device" and devices or metadata end}
  local selected = "normal policy"
  hooks["zerodeck/stream-audio"]({
    get_properties = function() return {["default-node.type"] = kind} end,
    get_source = function() return source end,
    get_data = function() return {parse = function() return nodes end} end,
    set_data = function(_, _, v) selected = v end,
  })
  return selected
end

local stream, jack = "/run/pipewire/stream-audio", "/run/pipewire/stream-jack"
for _, kind in ipairs({"audio.sink", "audio.source"}) do
  local all = {"usb", "codec", "bt"}
  files[stream], files[jack] = true, true
  assert(select(kind, all) == (kind == "audio.sink" and "codec" or "bt"))
  assert(select(kind, all, "codec") == "codec")
  assert(select(kind, all, "usb") == "usb")
  files[jack] = false
  assert(select(kind, all) == "bt")
  assert(select(kind, {"codec", "usb"}) == "usb")
  files[stream] = false
  assert(select(kind, all) == "normal policy")
end
timers[1](); timers[1]()
files[stream] = true
timers[1]()
files[jack] = true
timers[1]()
files[stream] = false
timers[1]()
assert(scans == 4)

local order = { "internal", "usb", "bluetooth", "jack" }
Conf = function() return {
  open = function() end, close = function() end,
  get_section_as_array = function() return order end,
} end
files["/data/zerodeck/stream-routing.conf"] = true
files[stream], files[jack] = true, false
local all = {"bt", "codec", "usb"}
assert(select("audio.source", all) == "codec")
assert(select("audio.sink", all) == "usb")
files["/run/pipewire/stream-speaker"] = true
assert(select("audio.sink", all) == "codec")
assert(select("audio.sink", all, "bt") == "bt")
files[jack] = true
assert(select("audio.sink", all) == "usb")

local codec_mic = "alsa_input.es8389.capture"
local codec_out = "alsa_output.es8389.playback"
cards[codec_mic], cards[codec_out] = cards.codec, cards.codec
order = {"bluetooth", "usb", "jack", "internal"}
local microphones, outputs = {codec_mic, "usb"}, {codec_out, "usb"}
files["/data/zerodeck/jack-mic-pin"] = true
assert(select("audio.source", microphones, codec_mic) == codec_mic)
files[jack] = false
assert(select("audio.source", microphones, codec_mic) == "usb")
assert(select("audio.sink", outputs, codec_out) == "usb")
files["/data/zerodeck/speaker-pin"] = true
assert(select("audio.sink", outputs, codec_out) == codec_out)
files[jack] = true
assert(select("audio.sink", outputs, codec_out) == "usb")
files["/data/zerodeck/jack-mic-pin"] = false
assert(select("audio.source", microphones, codec_mic) == codec_mic)
print("stream audio policy passed")
