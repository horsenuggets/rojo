--[[
	Defines the process for diffing a virtual DOM and the real DOM to compute a
	patch that can be later applied.
]]

local Packages = script.Parent.Parent.Parent.Packages
local Log = require(Packages.Log)

local invariant = require(script.Parent.Parent.invariant)
local ForwardSyncPolicy = require(script.Parent.Parent.ForwardSyncPolicy)
local getProperty = require(script.Parent.getProperty)
local Error = require(script.Parent.Error)
local liveStructure = require(script.Parent.liveStructure)
local decodeValue = require(script.Parent.decodeValue)
local trueEquals = require(script.Parent.trueEquals)
local services = require(script.Parent.services)
local unmanagedAttributes = require(script.Parent.unmanagedAttributes)

local function isEmpty(table)
	return next(table) == nil
end

local function shouldDeleteUnknownInstances(virtualInstance)
	if virtualInstance.Metadata ~= nil then
		return not virtualInstance.Metadata.ignoreUnknownInstances
	else
		return true
	end
end

local function noStep() end

-- `step` is called for every instance the walk touches, whether it is diffed,
-- added, or unknown, so a caller walking a large place can yield along the
-- way. Without one, diffing never yields. `structure` defaults to the live place
-- (see liveStructure).
local function diff(instanceMap, virtualInstances, rootId, step, structure)
	step = step or noStep
	structure = structure or liveStructure
	ForwardSyncPolicy.validateVirtual(instanceMap.forwardSyncPolicy, virtualInstances, rootId, step)

	-- Authorizing the property owner does not authorize its referents. Do not let
	-- logging stringify references, nested tables, or their metamethods in this mode.
	local function logValue(value)
		if instanceMap.forwardSyncPolicy then
			local kind = typeof(value)
			if kind == "Instance" or type(value) == "table" or kind == "userdata" then
				return "[Redacted value]"
			end
		end
		return value
	end

	local patch = {
		removed = {},
		added = {},
		updated = {},
	}

	local visited = {}
	local diffInternal

	-- Existing identities inside added subtrees are moves, not new instances.
	local function markIdAdded(id)
		step()
		if instanceMap.fromIds[id] ~= nil then
			diffInternal(id)
			return
		end
		local virtualInstance = virtualInstances[id]
		patch.added[id] = virtualInstance

		for _, childId in ipairs(virtualInstance.Children) do
			markIdAdded(childId)
		end
	end

	-- Internal recursive kernel for diffing an instance with the given ID.
	diffInternal = function(id)
		if visited[id] then
			return true
		end
		visited[id] = true
		step()
		local virtualInstance = virtualInstances[id]
		local instance = instanceMap.fromIds[id]

		if virtualInstance == nil then
			invariant("Cannot diff an instance not present in virtualInstances\nID: {}", id)
		end

		if instance == nil then
			invariant("Cannot diff an instance not present in InstanceMap\nID: {}", id)
		end
		assert(
			not ForwardSyncPolicy.excludesInstance(instanceMap.forwardSyncPolicy, instance),
			"Diffing reached a protected Studio-only subtree."
		)

		local changedClassName = nil
		if virtualInstance.ClassName ~= instance.ClassName then
			changedClassName = virtualInstance.ClassName
		end

		local changedName = nil
		if virtualInstance.Name ~= structure.name(instance) then
			changedName = virtualInstance.Name
		end

		local changedParent = nil
		if
			id ~= rootId
			and virtualInstance.Parent ~= nil
			and instanceMap.fromInstances[structure.parent(instance)] ~= virtualInstance.Parent
		then
			changedParent = virtualInstance.Parent
		end

		local changedProperties = {}
		for propertyName, virtualValue in pairs(virtualInstance.Properties) do
			local getProperySuccess, existingValueOrErr = getProperty(instance, propertyName)

			if getProperySuccess then
				local existingValue = existingValueOrErr
				local decodeSuccess, decodedValue

				-- If `virtualValue` is a ref then instead of decoding it to an instance,
				-- we change `existingValue` to be a ref. This is because `virtualValue`
				-- may point to an Instance which doesn't exist yet and therefore
				-- decoding it may throw an error.
				if next(virtualValue) == "Ref" then
					decodeSuccess, decodedValue = true, virtualValue

					if existingValue and typeof(existingValue) == "Instance" then
						local existingValueRef = instanceMap.fromInstances[existingValue]
						if existingValueRef then
							existingValue = { Ref = existingValueRef }
						end
					end
				else
					decodeSuccess, decodedValue = decodeValue(virtualValue, instanceMap)
					-- Compare against what applying would produce, which keeps the
					-- attributes the filesystem can't hold.
					if
						decodeSuccess
						and propertyName == "Attributes"
						and type(decodedValue) == "table"
						and type(existingValue) == "table"
					then
						decodedValue = unmanagedAttributes.merge(decodedValue, existingValue)
					end
				end

				if decodeSuccess then
					if not trueEquals(existingValue, decodedValue) then
						Log.debug(
							"{}.{} changed from '{}' to '{}'",
							instance:GetFullName(),
							propertyName,
							logValue(existingValue),
							logValue(decodedValue)
						)
						changedProperties[propertyName] = virtualValue
					end
				else
					Log.warn(
						"Failed to decode property {}.{}. Encoded property was: {:#?}",
						virtualInstance.ClassName,
						propertyName,
						logValue(virtualValue)
					)
				end
			else
				local err = existingValueOrErr

				if err.kind == Error.UnknownProperty then
					Log.trace("Skipping unknown property {}.{}", err.details.className, err.details.propertyName)
				else
					Log.trace("Skipping unreadable property {}.{}", err.details.className, err.details.propertyName)
				end
			end
		end

		if changedName ~= nil or changedClassName ~= nil or changedParent ~= nil or not isEmpty(changedProperties) then
			table.insert(patch.updated, {
				id = id,
				changedName = changedName,
				changedParent = changedParent,
				changedClassName = changedClassName,
				changedProperties = changedProperties,
				changedMetadata = nil,
			})
		end

		-- Traverse the list of children in the DOM. Any instance that has no
		-- corresponding virtual instance should be removed. Any instance that
		-- does have a corresponding virtual instance is recursively diffed.
		for _, childInstance in ipairs(structure.children(instance)) do
			-- Unknown children are only recorded here and never recursed into,
			-- so a wide folder of them needs its own chances to yield.
			step()
			assert(
				not ForwardSyncPolicy.excludesInstance(instanceMap.forwardSyncPolicy, instance),
				"Diffing retained a parent moved into a protected subtree."
			)
			if ForwardSyncPolicy.excludesChild(instanceMap.forwardSyncPolicy, instance, childInstance) then
				continue
			end
			assert(
				not ForwardSyncPolicy.excludesInstance(instanceMap.forwardSyncPolicy, childInstance),
				"Diffing encountered a child moved into a protected subtree."
			)
			local childId = instanceMap.fromInstances[childInstance]

			if childId == nil then
				-- pcall to avoid security permission errors
				local success, skip = pcall(function()
					-- We don't remove instances that aren't going to be saved anyway,
					-- such as the Rojo session lock value.
					return childInstance.Archivable == false
				end)
				if (success and skip) or services.isProtected(childInstance) then
					continue
				end

				-- This is an existing instance not present in the virtual DOM.
				-- We can mark it for deletion unless the user has asked us not
				-- to delete unknown stuff.
				if shouldDeleteUnknownInstances(virtualInstance) then
					table.insert(patch.removed, childInstance)
				end
			elseif virtualInstances[childId] == nil then
				if not services.isProtected(childInstance) then
					table.insert(patch.removed, childId)
				end
			else
				local diffSuccess, err = diffInternal(childId)

				if not diffSuccess then
					return false, err
				end
			end
		end

		-- Traverse the list of children in the virtual DOM. Any virtual
		-- instance that has no corresponding real instance should be created.
		for _, childId in ipairs(virtualInstance.Children) do
			assert(
				not ForwardSyncPolicy.excludesInstance(instanceMap.forwardSyncPolicy, instance),
				"Diffing retained a parent moved into a protected subtree."
			)
			local childInstance = instanceMap.fromIds[childId]

			if childInstance == nil then
				-- Hydration already resolved every service a plugin can reach, and
				-- the rest can't be created. A creatable instance a project puts at
				-- the root, like a Folder, is added like any other.
				local className = virtualInstances[childId].ClassName
				if instance:IsA("DataModel") and not services.isCreatable(className) then
					Log.debug("Skipping unreachable service {}", className)
					continue
				end

				-- This instance is present in the virtual DOM, but doesn't
				-- exist in the real DOM.
				markIdAdded(childId)
			else
				local diffSuccess, err = diffInternal(childId)
				if not diffSuccess then
					return false, err
				end
			end
		end

		return true
	end

	local diffSuccess, err = diffInternal(rootId)

	if not diffSuccess then
		return false, err
	end

	ForwardSyncPolicy.validatePatch(instanceMap.forwardSyncPolicy, patch, instanceMap, step)
	return true, patch
end

return diff
