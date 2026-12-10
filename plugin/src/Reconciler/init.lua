--[[
	This module defines the meat of the Rojo plugin and how it manages tracking
	and mutating the Roblox DOM.
]]

local Rojo = script:FindFirstAncestor("Rojo")
local Plugin = Rojo.Plugin

local Timer = require(Plugin.Timer)

local applyPatch = require(script.applyPatch)
local hydrate = require(script.hydrate)
local diff = require(script.diff)
local services = require(script.services)

local Reconciler = {}
Reconciler.__index = Reconciler

function Reconciler.new(instanceMap)
	local self = {
		-- Tracks all of the instances known by the reconciler by ID.
		__instanceMap = instanceMap,
	}

	return setmetatable(self, Reconciler)
end

function Reconciler:applyPatch(patch, step, beginMutation, acceptedRemovals)
	Timer.start("Reconciler:applyPatch", if step then "wall" else "cpu")

	local ok, unappliedPatch, sourceOperations =
		pcall(applyPatch, self.__instanceMap, patch, step, beginMutation, acceptedRemovals)

	Timer.stop()
	if not ok then
		error(unappliedPatch, 0)
	end
	return unappliedPatch, sourceOperations
end

-- Hydrating and diffing walk the whole place, and call `step` as they go so
-- the caller can yield or stop the walk by raising an error. The timer is
-- stopped either way, so a cancelled walk doesn't leave it running. An opaque
-- step can yield at any point, so only walks without one can use a CPU scope.
function Reconciler:hydrate(virtualInstances, rootId, rootInstance, step, structure)
	Timer.start("Reconciler:hydrate", if step then "wall" else "cpu")
	local ok, result = pcall(hydrate, self.__instanceMap, virtualInstances, rootId, rootInstance, step, structure)
	Timer.stop()

	if not ok then
		error(result, 0)
	end
	return result
end

function Reconciler:diff(virtualInstances, rootId, step, structure)
	Timer.start("Reconciler:diff", if step then "wall" else "cpu")
	local ok, success, result = pcall(diff, self.__instanceMap, virtualInstances, rootId, step, structure)
	Timer.stop()

	if not ok then
		error(success, 0)
	end
	return success, result
end

--[[
	Whether hydration found every virtual instance that a diff would otherwise add.
	Like `diff`, this passes over services under the DataModel that a plugin can't
	reach or create, along with everything inside them.
]]
function Reconciler:hydratedAll(virtualInstances, rootId, step)
	local fromIds = self.__instanceMap.fromIds
	if fromIds[rootId] == nil then
		return false
	end
	local pending = { rootId }
	while #pending > 0 do
		step()
		local id = table.remove(pending)
		local isDataModel = fromIds[id]:IsA("DataModel")
		for _, childId in virtualInstances[id].Children do
			if fromIds[childId] ~= nil then
				table.insert(pending, childId)
			elseif not isDataModel or services.isCreatable(virtualInstances[childId].ClassName) then
				return false
			end
		end
	end
	return true
end

return Reconciler
