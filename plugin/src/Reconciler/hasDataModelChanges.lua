--[[

hasDataModelChanges

Checks whether applying a patch may change Studio before opening an undo recording.
Metadata and exact same-value updates must not commit an empty recording and erase redo.

--]]

const RbxDom = require("../../Packages/RbxDom")
const decodeValue = require("./decodeValue")
const getProperty = require("./getProperty")
const services = require("./services")
const unmanagedAttributes = require("./unmanagedAttributes")
const valueComponents = require("./valueComponents")

const function exactEquals(a, b)
	if a == b then
		return true
	end
	const typeA, typeB = typeof(a), typeof(b)
	if typeA == "number" and typeB == "number" then
		return a ~= a and b ~= b
	end
	if typeA == "table" and typeB == "table" then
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
	if typeA == "EnumItem" and typeB == "number" then
		return a.Value == b
	end
	if typeA == typeB then
		const aComponents, bComponents = valueComponents(a), valueComponents(b)
		if aComponents ~= nil and bComponents ~= nil then
			return exactEquals(aComponents, bComponents)
		end
	end
	return false
end

const function tagsEqual(current, target)
	const currentSet, targetSet = {}, {}
	for _, tag in current do
		currentSet[tag] = true
	end
	for _, tag in target do
		targetSet[tag] = true
	end
	return exactEquals(currentSet, targetSet)
end

return function(instanceMap, patch, readSource)
	assert(type(instanceMap) == "table", "Instance map must be a table.")
	assert(type(patch) == "table", "Patch must be a table.")
	assert(type(readSource) == "function", "Source reader must be a function.")

	const removedIds = {}
	for _, removed in patch.removed do
		const instance = if typeof(removed) == "Instance" then removed else instanceMap.fromIds[removed]
		if type(removed) == "string" then
			removedIds[removed] = true
		end
		-- An undone creation is already unparented. Its deletion acknowledgement
		-- only retires mappings, just like a missing or protected removal target.
		if instance ~= nil and instance.Parent ~= nil and not services.isProtected(instance) then
			return true
		end
	end
	for id in patch.added do
		-- Already-mapped announcements are skipped, but paired removals reify them.
		if instanceMap.fromIds[id] == nil or removedIds[id] then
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
				const descriptor = RbxDom.findCanonicalPropertyDescriptor(instance.ClassName, propertyName)
				-- Match setProperty after decoding. Unwritable descriptors may trigger
				-- replacement fallback, while unknown properties are skipped entirely.
				if descriptor == nil then
					return true
				end
				if descriptor.scriptability == "None" or descriptor.scriptability == "Read" then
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
				if propertyName == "Tags" then
					return tagsEqual(current, target)
				end
				if propertyValue.Float32 ~= nil then
					-- JSON numbers are doubles; compare the exact float the engine will store.
					return exactEquals(current, string.unpack("f", string.pack("f", target)))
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
