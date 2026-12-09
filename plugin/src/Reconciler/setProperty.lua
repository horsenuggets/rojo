--[[
	Attempts to set a property on the given instance.
]]

local Packages = script.Parent.Parent.Parent.Packages
local Log = require(Packages.Log)
local RbxDom = require(Packages.RbxDom)
local Error = require(script.Parent.Error)
local ForwardSyncPolicy = require(script.Parent.Parent.ForwardSyncPolicy)
local createSourceSetter = require(script.Parent.setSource)

local setSource = createSourceSetter.shared()

local function physicalRefusal(propertyName, message)
	return false, Error.new(Error.OtherPropertyError, { propertyName = propertyName, message = message })
end

-- Source success means accepted, not committed. The third result is an operation whose
-- terminal outcome is also reported through the map's onSourceOutcome callback.
local function setProperty(instance, propertyName, value, instanceMap, serverOperation, sourceAccessGuard)
	local policy = if instanceMap then instanceMap.forwardSyncPolicy else nil
	local checkPhysicalBudget, revalidatePhysical
	if policy ~= nil then
		-- The shared boundary guards before ClassName lookup and canonicalizes aliases.
		local refusal
		refusal, checkPhysicalBudget, revalidatePhysical =
			ForwardSyncPolicy.physicalBoundary(instanceMap, instance, propertyName, value)
		if refusal ~= nil then
			return physicalRefusal(propertyName, refusal)
		end
	end
	local descriptor = RbxDom.findCanonicalPropertyDescriptor(instance.ClassName, propertyName)

	-- We can skip unknown properties; they're not likely reflected to Lua.
	--
	-- A good example of a property like this is `Model.ModelInPrimary`, which
	-- is serialized but not reflected to Lua.
	if descriptor == nil then
		Log.trace("Skipping unknown property {}.{}", instance.ClassName, propertyName)

		return true
	end

	if descriptor.scriptability == "None" or descriptor.scriptability == "Read" then
		return false,
			Error.new(Error.UnwritableProperty, {
				className = instance.ClassName,
				propertyName = propertyName,
			})
	end

	local writeSuccess, err, operation
	if propertyName == "Source" and instance:IsA("LuaSourceContainer") then
		local function accessGuard()
			return not ForwardSyncPolicy.excludesInstance(policy, instance)
				and (sourceAccessGuard == nil or sourceAccessGuard())
		end
		if instanceMap and instanceMap.fromInstances[instance] ~= nil then
			writeSuccess, err =
				pcall(instanceMap.setSource, instanceMap, instance, value, nil, serverOperation, accessGuard)
		else
			local setter = if instanceMap then instanceMap.sourceSetter else setSource
			writeSuccess, err = pcall(setter, instance, value, nil, serverOperation, accessGuard)
		end
		if writeSuccess then
			operation = err
			if operation.Status ~= "pending" and operation.Status ~= "committed" then
				writeSuccess, err = false, operation.Error or operation.Reason or operation.Status
			end
		end
		if not writeSuccess then
			err = RbxDom.Error.new(RbxDom.Error.Kind.Roblox, tostring(err))
		end
	else
		local checkAccess
		if policy ~= nil then
			if descriptor.scriptability == "Custom" then
				checkAccess = revalidatePhysical
			else
				checkAccess = function()
					checkPhysicalBudget()
					ForwardSyncPolicy.validateAssignment(policy, instance, descriptor.name, value, checkPhysicalBudget)
					checkPhysicalBudget()
				end
			end
			checkAccess()
		end
		if policy ~= nil and descriptor.scriptability == "Custom" then
			if typeof(descriptor.writeGuarded) ~= "function" then
				return physicalRefusal(propertyName, "Protected custom property writes require guarded DOM support.")
			end
			writeSuccess, err = descriptor:writeGuarded(instance, value, checkAccess)
		else
			const worldRoot = if descriptor.name == "CFrame" and instance:IsA("BasePart")
				then instance:FindFirstAncestorWhichIsA("WorldRoot")
				else nil
			if worldRoot then
				-- Scalar CFrame writes can drag other joined parts outside this patch.
				writeSuccess, err = pcall(
					worldRoot.BulkMoveTo,
					worldRoot,
					{ instance },
					{ value },
					Enum.BulkMoveMode.FireCFrameChanged
				)
				if not writeSuccess then
					err = RbxDom.Error.new(RbxDom.Error.Kind.Roblox, tostring(err))
				end
			else
				writeSuccess, err = descriptor:write(instance, value)
			end
		end
	end

	if not writeSuccess then
		if err.kind == RbxDom.Error.Kind.Roblox and err.extra:find("lacking permission") then
			return false,
				Error.new(Error.LackingPropertyPermissions, {
					className = instance.ClassName,
					propertyName = propertyName,
				})
		end

		return false,
			Error.new(Error.OtherPropertyError, {
				className = instance.ClassName,
				propertyName = propertyName,
			})
	end

	return true, nil, operation
end

return setProperty
