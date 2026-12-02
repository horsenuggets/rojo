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
local MAX_PHYSICAL_MEMBERS = 256
local MAX_PHYSICAL_CHECKS = 4096
local PHYSICAL_BUDGET = 0.1

local function physicalRefusal(propertyName, message)
	return false, Error.new(Error.OtherPropertyError, { propertyName = propertyName, message = message })
end

-- These checks must stay synchronous with descriptor:write. A post-write fence cannot
-- undo movement of a protected part through an otherwise public rigid assembly.
local function validatePhysicalWrite(instance, propertyName, value, instanceMap, check)
	local policy = instanceMap.forwardSyncPolicy
	if ForwardSyncPolicy.excludesInstance(policy, instance, check) then
		return "A physical assignment targets a protected Studio-only subtree. Assignment was refused."
	end
	local property = string.lower(propertyName)
	-- ScaleTo mutates descendants and may move joined parts outside the model.
	-- Do not inspect protected payloads or issue an unverified recursive mutation.
	if instance:IsA("Model") and property == "scale" then
		return "Recursive Model scaling is unsupported in protected sessions. Assignment was refused."
	end
	local transform = property == "cframe"
		or property == "position"
		or property == "orientation"
		or property == "rotation"
	local joint = instance:IsA("JointInstance")
	local weld = instance:IsA("WeldConstraint")
	local endpointWrite = property == "part0" or property == "part1"
	local jointWrite = endpointWrite or property == "enabled"
	if joint then
		jointWrite = jointWrite or property == "c0" or property == "c1" or property == "transform"
	end
	if not (instance:IsA("BasePart") and transform) and not ((joint or weld) and jointWrite) then
		return nil
	end

	local function connectedParts(part)
		check()
		-- Only this native call is caught. Policy/budget failures and cancellation must
		-- propagate, and native errors must never stringify an endpoint or its payload.
		-- Issued engine calls cannot be preempted; recheck the budget before writing.
		local success, parts = pcall(function()
			return part:GetConnectedParts(true)
		end)
		check()
		if not success or type(parts) ~= "table" or getmetatable(parts) ~= nil then
			return nil
		end
		return parts
	end
	if instance:IsA("BasePart") then
		local parts = connectedParts(instance)
		if parts == nil then
			return "The physical connectivity boundary is unsupported. Assignment was refused."
		end
		-- Do not inspect even one returned identity for transforms, public or private.
		if next(parts) ~= nil then
			return "Joined BasePart transforms are unsupported in protected sessions. Assignment was refused."
		end
		return nil
	end

	local mapped = instanceMap.fromInstances
	if type(mapped) ~= "table" then
		return "The rigid-joint identity boundary is unknown. Assignment was refused."
	end
	local function managedPublic(part)
		check()
		-- Identity membership MUST precede all endpoint property and ancestry access.
		return rawget(mapped, part) ~= nil and not ForwardSyncPolicy.excludesInstance(policy, part, check)
	end
	local endpoints = { instance.Part0, instance.Part1, if endpointWrite then value else nil }
	for index = 1, 3 do
		local endpoint = endpoints[index]
		if endpoint ~= nil and not managedPublic(endpoint) then
			return "A rigid-joint endpoint is not known managed-public. Assignment was refused."
		end
	end
	local seen, members = {}, 0
	for index = 1, 3 do
		local endpoint = endpoints[index]
		if endpoint == nil or seen[endpoint] then
			continue
		end
		seen[endpoint] = true
		local parts = connectedParts(endpoint)
		if parts == nil or #parts > MAX_PHYSICAL_MEMBERS then
			return "The bounded rigid-joint connectivity boundary is unsupported. Assignment was refused."
		end
		for _, part in parts do
			members += 1
			if members > MAX_PHYSICAL_MEMBERS then
				return "Rigid-joint connectivity exceeded its member limit. Assignment was refused."
			end
			if not managedPublic(part) then
				return "A rigid-joint component is not known managed-public. Assignment was refused."
			end
		end
	end
	check()
	return nil
end

-- Source success means accepted, not committed. The third result is an operation whose
-- terminal outcome is also reported through the map's onSourceOutcome callback.
local function setProperty(instance, propertyName, value, instanceMap, serverOperation, sourceAccessGuard)
	local policy = if instanceMap then instanceMap.forwardSyncPolicy else nil
	local checkPhysicalBudget
	if policy ~= nil then
		local deadline, checks = os.clock() + PHYSICAL_BUDGET, 0
		checkPhysicalBudget = function()
			checks += 1
			assert(
				checks <= MAX_PHYSICAL_CHECKS and os.clock() < deadline,
				"Physical assignment verification exceeded its synchronous budget. Assignment was refused."
			)
		end
		-- Refuse before ClassName/descriptor lookup, connectivity or Source access.
		if ForwardSyncPolicy.excludesInstance(policy, instance, checkPhysicalBudget) then
			return physicalRefusal(propertyName, "A mutation targets a protected Studio-only subtree.")
		end
	end
	local descriptor = RbxDom.findCanonicalPropertyDescriptor(instance.ClassName, propertyName)
	if policy ~= nil then
		-- Check canonical descriptors and known legacy spellings even when this
		-- reflection snapshot would otherwise silently skip the legacy property.
		local refusal = validatePhysicalWrite(
			instance,
			if descriptor ~= nil then descriptor.name else propertyName,
			value,
			instanceMap,
			checkPhysicalBudget
		)
		if refusal ~= nil then
			return physicalRefusal(propertyName, refusal)
		end
	end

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
		if policy ~= nil then
			checkPhysicalBudget()
		end
		writeSuccess, err = descriptor:write(instance, value)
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
