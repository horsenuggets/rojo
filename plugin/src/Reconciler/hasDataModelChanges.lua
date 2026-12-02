--[[

hasDataModelChanges

Checks whether applying a patch may change Studio before opening an undo recording.
Metadata and exact same-value updates must not commit an empty recording and erase redo.

--]]

const decodeValue = require("./decodeValue")
const getProperty = require("./getProperty")
const unmanagedAttributes = require("./unmanagedAttributes")

const function exactEquals(a, b)
	if type(a) == "table" and type(b) == "table" then
		for key, value in a do
			if not exactEquals(value, b[key]) then
				return false
			end
		end
		for key in b do
			if a[key] == nil then
				return false
			end
		end
		return true
	end

	-- The protocol's Enum values decode to numbers, but reflected reads return items.
	if typeof(a) == "EnumItem" and type(b) == "number" then
		return a.Value == b
	end
	return a == b
end

return function(instanceMap, patch, readSource)
	assert(type(instanceMap) == "table", "Instance map must be a table.")
	assert(type(patch) == "table", "Patch must be a table.")
	assert(type(readSource) == "function", "Source reader must be a function.")

	if next(patch.removed) ~= nil then
		return true
	end
	for id in patch.added do
		-- applyPatch skips announcements of instances that are already mapped. Paired
		-- removals still replace them and have already been counted above.
		if instanceMap.fromIds[id] == nil then
			return true
		end
	end

	for _, update in patch.updated do
		const instance = instanceMap.fromIds[update.id]
		if instance == nil or update.changedClassName ~= nil then
			return true
		end
		if update.changedName ~= nil and instance.Name ~= update.changedName then
			return true
		end
		if update.changedParent ~= nil then
			const parent = instanceMap.fromIds[update.changedParent]
			if parent == nil or instance.Parent ~= parent then
				return true
			end
		end

		for propertyName, propertyValue in update.changedProperties or {} do
			-- Failed reads or decodes can lead to replacement through sync fallback.
			const ok, unchanged = pcall(function()
				const decoded, target = decodeValue(propertyValue, instanceMap)
				if not decoded then
					return false
				end

				local current
				if propertyName == "Source" and instance:IsA("LuaSourceContainer") then
					current = readSource(instance)
					if type(current) ~= "string" then
						return false
					end
				else
					const readable, value = getProperty(instance, propertyName)
					if not readable then
						return false
					end
					current = value
				end

				if propertyName == "Attributes" and type(target) == "table" then
					return exactEquals(current, unmanagedAttributes.merge(target, current))
				end
				if propertyValue.Float32 ~= nil then
					-- JSON numbers are doubles; compare the exact float the engine will store.
					return current == string.unpack("f", string.pack("f", target))
				end
				return exactEquals(current, target)
			end)
			if not ok or not unchanged then
				return true
			end
		end
	end

	return false
end
