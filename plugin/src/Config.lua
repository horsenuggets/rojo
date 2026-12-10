local strict = require(script.Parent.strict)

local isDevBuild = script.Parent.Parent:FindFirstChild("ROJO_DEV_BUILD") ~= nil

local Version = script.Parent.Parent.Version
local trimmedVersionValue = Version.Value:gsub("^%s+", ""):gsub("%s+$", "")
local major, minor, patch, metadata = trimmedVersionValue:match("^(%d+)%.(%d+)%.(%d+)(.*)$")

local realVersion = { major, minor, patch, metadata }
for i = 1, 3 do
	local num = tonumber(realVersion[i])
	if num then
		realVersion[i] = num
	else
		error(("invalid version `%s` (field %d)"):format(realVersion[i], i))
	end
end

return strict("Config", {
	isDevBuild = isDevBuild,
	codename = "Epiphany",
	version = realVersion,
	expectedServerVersionString = ("%d.%d or newer"):format(realVersion[1], realVersion[2]),
	-- Must match the server's ordinary and explicit-direction protocol constants.
	protocolVersion = 16,
	directionalProtocolVersion = 17,
	forwardSyncProtocolVersion = 18,
	-- Capture peers must enforce exclusions before inspecting service children.
	syncbackProtocolVersion = 14,
	defaultHost = "localhost",
	defaultPort = "34872",
	syncRemindersEnabled = false,
	-- Set by a build tool before Studio opens the place, formatted as
	-- `host:port`, so a throwaway live edit place reconnects without any UI.
	liveEditAttribute = "__RojoPlus_LiveEditUrl",
	liveEditSessionAttribute = "__RojoPlus_LiveEditSessionId",
	liveEditDirectionAttribute = "__RojoPlus_LiveEditDirection",
	-- Saved with the place so a new plugin lifetime cannot silently rehydrate by name.
	liveEditBootstrapAttribute = "__RojoPlus_LiveEditBootstrapped",
	-- The message cursor the server exported the place at. Cleared when the plugin
	-- loads, so only the first connect of a pristine place can trust it.
	liveEditExportCursorAttribute = "__RojoPlus_LiveEditExportCursor",
})
