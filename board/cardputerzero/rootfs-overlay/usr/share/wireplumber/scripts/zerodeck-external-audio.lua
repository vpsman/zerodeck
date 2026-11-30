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
