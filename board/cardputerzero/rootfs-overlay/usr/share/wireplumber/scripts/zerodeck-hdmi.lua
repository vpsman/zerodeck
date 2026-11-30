local utils = require ("common-utils")
local function ready()
  return GLib.access ("/run/pipewire/hdmi-audio", "f")
end
local function profile(device)
  local wanted = ready() and "output:hdmi-stereo" or "off"
  for pod in device:iterate_params ("EnumProfile") do
    local p = utils.parseParam (pod, "EnumProfile")
    if p and p.name == wanted then return p end
  end
end

SimpleEventHook {
  name = "zerodeck/hdmi-profile",
  after = { "device/find-best-profile" },
  before = { "device/apply-profile" },
  interests = { EventInterest { Constraint { "event.type", "=", "select-profile" } } },
  execute = function (event)
    local device = event:get_subject ()
    if device.properties["device.name"] == "alsa_card.vc4-hdmi" then
      event:set_data ("selected-profile", profile(device))
    end
  end
}:register ()

local devices = ObjectManager {
  Interest { type = "device", Constraint { "device.name", "=", "alsa_card.vc4-hdmi" } }
}
devices:activate ()
local previous
hdmi_timer = Core.timeout_add (250, function ()
  local current = ready()
  if current ~= previous then
    previous = current
    for d in devices:iterate () do
      local p = profile(d)
      if p then
        d:set_param ("Profile", Pod.Object { "Spa:Pod:Object:Param:Profile", "Profile", index = p.index })
      end
    end
  end
  return true
end)

-- Keep the configured HDMI name so it becomes default again on reconnect.
SimpleEventHook {
  name = "zerodeck/hdmi-fallback",
  after = { "default-nodes/find-best-default-node" },
  before = { "default-nodes/apply-default-node" },
  interests = { EventInterest { Constraint { "event.type", "=", "select-default-node" } } },
  execute = function (event)
    if ready() or event:get_properties()["default-node.type"] ~= "audio.sink" then return end
    local om = event:get_source ():call ("get-object-manager", "metadata")
    local meta = om:lookup { Constraint { "metadata.name", "=", "default" } }
    local configured = meta and meta:find (0, "default.configured.audio.sink")
    if not configured or Json.Raw(configured):parse().name ~= "alsa_output.vc4-hdmi.hdmi-stereo" then return end
    for _, node in ipairs(event:get_data ("available-nodes"):parse()) do
      if node["node.name"]:match("^alsa_output%.es8389%.") then
        event:set_data ("selected-node", node["node.name"])
        return
      end
    end
  end
}:register ()
