-- Card serials increase when PipeWire publishes a device. Using the card
-- keeps a profile change on an older headset from taking over the default.
SimpleEventHook {
  name = "zerodeck/external-audio",
  after = { "default-nodes/find-best-default-node" },
  before = { "zerodeck/hdmi-fallback", "default-nodes/apply-default-node" },
  interests = { EventInterest { Constraint { "event.type", "=", "select-default-node" } } },
  execute = function (event)
    local kind = event:get_properties ()["default-node.type"]
    if kind ~= "audio.source" and kind ~= "audio.sink" then return end
    local source = event:get_source ()
    local devices = source:call ("get-object-manager", "device")
    local metadata = source:call ("get-object-manager", "metadata"):lookup {
      Constraint { "metadata.name", "=", "default" }
    }
    local configured = metadata and metadata:find (0, "default.configured." .. kind)
    local preferred = configured and Json.Raw (configured):parse ().name
    local newest, priority, winner = -1, -1, nil
    for _, node in ipairs (event:get_data ("available-nodes"):parse ()) do
      if node["node.name"] == preferred then return end
      if node["device.id"] and (kind ~= "audio.source" or node["media.class"] ~= "Audio/Sink") then
        local card = devices:lookup { Constraint { "object.id", "=", node["device.id"] } }
        local props = card and card.properties
        if props and (props["device.bus"] == "usb" or props["device.api"] == "bluez5") then
          local serial = tonumber (props["object.serial"])
          local rank = tonumber (node["priority.session"]) or 0
          if serial and (serial > newest or (serial == newest and rank > priority)) then
            newest, priority, winner = serial, rank, node["node.name"]
          end
        end
      end
    end
    if winner then event:set_data ("selected-node", winner) end
  end
}:register ()

-- Jack insertion does not add a PipeWire node. Re-run default selection
-- on insertion, removal and stream lifetime changes without saving a pin.
local function state ()
  if not GLib.access ("/run/pipewire/stream-audio", "f") then return "idle" end
  if GLib.access ("/run/pipewire/stream-jack", "f") then return "jack" end
  return "stream"
end

local previous
stream_route_timer = Core.timeout_add (100, function ()
  local current = state ()
  if previous ~= current then
    local source = Plugin.find ("standard-event-source")
    if source then
      previous = current
      source:call ("schedule-rescan", "default-nodes")
    end
  end
  return true
end)

SimpleEventHook {
  name = "zerodeck/stream-audio",
  after = { "zerodeck/hdmi-fallback", "zerodeck/external-audio",
            "default-nodes/find-selected-default-node", "default-nodes/find-stored-default-node" },
  before = { "default-nodes/apply-default-node" },
  interests = { EventInterest { Constraint { "event.type", "=", "select-default-node" } } },
  execute = function (event)
    local current = state ()
    local kind = event:get_properties ()["default-node.type"]
    if current == "idle" or (kind ~= "audio.source" and kind ~= "audio.sink") then return end
    local source = event:get_source ()
    local meta = source:call ("get-object-manager", "metadata"):lookup {
      Constraint { "metadata.name", "=", "default" }
    }
    local configured = meta and meta:find (0, "default.configured." .. kind)
    local pin = configured and Json.Raw (configured):parse ().name
    local input = kind == "audio.source"
    local order = { "jack", "bluetooth", "usb", "internal" }
    local path = "/data/zerodeck/stream-routing.conf"
    if GLib.access (path, "f") then
      local conf = Conf (path)
      if not conf:open () then
        local saved = conf:get_section_as_array (input and "microphone" or "playback")
        if #saved == #order then order = saved end
        conf:close ()
      end
    end
    local ranks = {}
    for i, route in ipairs (order) do ranks[route] = #order + 1 - i end
    local winner, best, priority = nil, -1, -1
    local devices = source:call ("get-object-manager", "device")
    for _, node in ipairs (event:get_data ("available-nodes"):parse ()) do
      local name = node["node.name"]
      local pin_available = true
      if input and name:match ("^alsa_input%.es8389%.") then
        pin_available = current == "jack" or not GLib.access ("/data/zerodeck/jack-mic-pin", "f")
      elseif not input and name:match ("^alsa_output%.es8389%.") then
        local speaker_pin = GLib.access ("/data/zerodeck/speaker-pin", "f")
        pin_available = (current == "jack" and not speaker_pin) or (current ~= "jack" and speaker_pin)
      end
      if name == pin and pin_available then
        event:set_data ("selected-node", name)
        return
      end
      if node["device.id"] and (kind ~= "audio.source" or node["media.class"] ~= "Audio/Sink") then
        local card = devices:lookup { Constraint { "object.id", "=", node["device.id"] } }
        local props = card and card.properties or {}
        local rank
        if props["device.name"] == "alsa_card.es8389" then
          -- With no external sink the kernel guard keeps the amplifier off.
          if input then rank = ranks.internal
          elseif current == "jack" then rank = ranks.jack
          elseif GLib.access ("/run/pipewire/stream-speaker", "f") then rank = ranks.internal
          else rank = 0 end
        elseif props["device.api"] == "bluez5" then rank = ranks.bluetooth
        elseif props["device.bus"] == "usb" then rank = ranks.usb end
        local session = tonumber (node["priority.session"]) or 0
        if rank and (rank > best or (rank == best and session > priority)) then
          winner, best, priority = name, rank, session
        end
      end
    end
    if winner then event:set_data ("selected-node", winner) end
  end
}:register ()
