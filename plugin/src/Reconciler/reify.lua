--[[
	"Reifies" a virtual DOM, constructing a real DOM with the same shape.
]]

local ForwardSyncPolicy = require(script.Parent.Parent.ForwardSyncPolicy)
local invariant = require(script.Parent.Parent.invariant)
local PatchSet = require(script.Parent.Parent.PatchSet)
local setProperty = require(script.Parent.setProperty)
local decodeValue = require(script.Parent.decodeValue)

-- How the server encodes a reference that points at nothing.
local NULL_REF = "00000000000000000000000000000000"

local function noStep() end

local function addAllToPatch(patchSet, virtualInstances, id, step)
	local pending = { id }
	while #pending > 0 do
		step()
		local current = table.remove(pending)
		local virtualInstance = virtualInstances[current]
		patchSet.added[current] = virtualInstance
		for _, childId in ipairs(virtualInstance.Children) do
			step()
			if virtualInstances[childId] ~= nil then
				table.insert(pending, childId)
			end
		end
	end
end

local function reifyInstanceInner(deferredRefs, instanceMap, virtualInstances, step, unappliedPatch, pending, created)
	local cooperative = step ~= nil
	step = step or noStep
	local policy = instanceMap.forwardSyncPolicy

	-- Explicit frames keep a deep hierarchy off the Lua call stack. Cooperative
	-- construction publishes each new empty parent before it starts its children,
	-- rather than parenting a completed, potentially enormous detached subtree.
	while #pending > 0 do
		step()
		local frame = pending[#pending]
		local virtualInstance = virtualInstances[frame.id]
		if virtualInstance == nil then
			invariant("Cannot reify an instance not present in virtualInstances\nID: {}", frame.id)
		end

		if frame.instance == nil then
			-- Validate the actual intermediate path, not a later move in the patch.
			ForwardSyncPolicy.validatePublication(policy, frame.parent, virtualInstance.Name)
			-- Protected construction owns only this immediate empty identity, never an
			-- arbitrary unparented subtree that could have latent incoming private links.
			local createSuccess, instance
			if cooperative and policy ~= nil then
				createSuccess, instance = ForwardSyncPolicy.createPublicInstance(
					instanceMap,
					virtualInstance.ClassName,
					virtualInstance.Name,
					frame.parent
				)
			else
				createSuccess, instance = pcall(Instance.new, virtualInstance.ClassName)
			end
			if not createSuccess then
				addAllToPatch(unappliedPatch, virtualInstances, frame.id, step)
				table.remove(pending)
				continue
			end
			frame.instance = instance
			if not cooperative then
				created[instance] = frame.id
			end
			if not cooperative or policy == nil then
				instanceMap:__assignStructuralProperty(instance, "Name", virtualInstance.Name)
			end
			if policy ~= nil then
				frame.sourceAccessGuard = function()
					-- Detached noncooperative frames still belong to their intended public
					-- ancestry. Retain that boundary until asynchronous Source work drains.
					return (frame.parentAccessGuard == nil or frame.parentAccessGuard())
						and not ForwardSyncPolicy.excludesInstance(policy, instance)
						and pcall(ForwardSyncPolicy.validatePublication, policy, frame.parent, instance.Name)
				end
			end
			if cooperative then
				ForwardSyncPolicy.validatePublication(policy, frame.parent, instance.Name)
				-- Protected instances are already published inside their owned boundary.
				-- Do not yield before mapping or the next cancellation boundary.
				if policy == nil then
					instanceMap:__assignStructuralProperty(instance, "Parent", frame.parent)
				end
				ForwardSyncPolicy.validateInstance(policy, instance)
				instanceMap:insert(frame.id, instance)
				frame.published = true
			end
			frame.cursor = 1

			local unappliedProperties = {}
			for propertyName, virtualValue in pairs(virtualInstance.Properties) do
				step()
				ForwardSyncPolicy.validateInstance(policy, instance)
				if next(virtualValue) == "Ref" then
					table.insert(deferredRefs, {
						id = frame.id,
						instance = instance,
						propertyName = propertyName,
						virtualValue = virtualValue,
					})
					continue
				end

				local decodeSuccess, value = decodeValue(virtualValue, instanceMap)
				if not decodeSuccess then
					unappliedProperties[propertyName] = virtualValue
					continue
				end
				step()
				ForwardSyncPolicy.validateAssignment(policy, instance, propertyName, value)
				if cooperative then
					instanceMap:pauseInstance(instance)
				end
				if not setProperty(instance, propertyName, value, instanceMap, nil, frame.sourceAccessGuard) then
					unappliedProperties[propertyName] = virtualValue
				end
			end
			if next(unappliedProperties) ~= nil then
				table.insert(unappliedPatch.updated, {
					id = frame.id,
					changedProperties = unappliedProperties,
				})
			end
		end

		local childId = virtualInstance.Children[frame.cursor]
		if childId ~= nil then
			frame.cursor += 1
			-- An already-known child keeps its identity and receives a separate move.
			if instanceMap.fromIds[childId] == nil then
				table.insert(pending, {
					id = childId,
					parent = frame.instance,
					parentAccessGuard = frame.sourceAccessGuard,
				})
			end
		else
			if not cooperative then
				-- Property work (notably Source) can yield even without a budget callback.
				ForwardSyncPolicy.validateInstance(policy, frame.instance)
				ForwardSyncPolicy.validatePublication(policy, frame.parent, frame.instance.Name)
				instanceMap:__assignStructuralProperty(frame.instance, "Parent", frame.parent)
				ForwardSyncPolicy.validateInstance(policy, frame.instance)
				instanceMap:insert(frame.id, frame.instance)
			end
			table.remove(pending)
		end
	end

	return unappliedPatch
end

local function reifyInstance(deferredRefs, instanceMap, virtualInstances, rootId, parentInstance, step, unappliedPatch)
	local pending = { { id = rootId, parent = parentInstance } }
	local created = {}
	local success, result = pcall(
		reifyInstanceInner,
		deferredRefs,
		instanceMap,
		virtualInstances,
		step,
		unappliedPatch or PatchSet.newEmpty(),
		pending,
		created
	)
	if not success then
		-- Published cooperative additions remain applied. Only discard detached new
		-- objects, including any already-mapped children of a noncooperative frame.
		for _, frame in pending do
			local instance = frame.instance
			if instance ~= nil and not frame.published then
				if not pcall(ForwardSyncPolicy.validateRemoval, instanceMap.forwardSyncPolicy, instance) then
					continue
				end
				if instance.Parent ~= nil then
					continue
				end
				local safe, refusal = pcall(ForwardSyncPolicy.physicalBoundary, instanceMap, instance, "Destroy", nil)
				if not safe or refusal ~= nil then
					continue
				end
				for child, id in created do
					if (child == instance or child:IsDescendantOf(instance)) and instanceMap.fromIds[id] == child then
						instanceMap:removeInstance(child)
					end
				end
				-- Recheck after observer teardown; Destroy also performs native detachment.
				local checked, blocked, check =
					pcall(ForwardSyncPolicy.physicalBoundary, instanceMap, instance, "Destroy", nil)
				if checked and blocked == nil then
					check()
					instance:Destroy()
				end
			end
		end
		error(result, 0)
	end
	return result
end

local function applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch, step, beforeAssignment)
	local cooperative = step ~= nil
	step = step or noStep
	local function markFailed(id, propertyName, virtualValue)
		for _, existingUpdate in ipairs(unappliedPatch.updated) do
			step()
			if existingUpdate.id == id then
				existingUpdate.changedProperties[propertyName] = virtualValue
				return
			end
		end

		table.insert(unappliedPatch.updated, {
			id = id,
			changedProperties = {
				[propertyName] = virtualValue,
			},
		})
	end

	for _, entry in deferredRefs do
		step()
		ForwardSyncPolicy.validateInstance(instanceMap.forwardSyncPolicy, entry.instance)
		local _, refId = next(entry.virtualValue)
		if refId == nil then
			continue
		end
		if refId == NULL_REF then
			ForwardSyncPolicy.validateAssignment(instanceMap.forwardSyncPolicy, entry.instance, entry.propertyName, nil)
			if cooperative then
				instanceMap:pauseInstance(entry.instance)
			end
			local finish = if beforeAssignment ~= nil
				then beforeAssignment(entry.instance, entry.propertyName, nil)
				else nil
			local success = setProperty(entry.instance, entry.propertyName, nil, instanceMap)
			if finish ~= nil then
				finish(success)
			end
			if not success then
				markFailed(entry.id, entry.propertyName, entry.virtualValue)
			end
			continue
		end

		local targetInstance = instanceMap.fromIds[refId]
		if targetInstance == nil then
			markFailed(entry.id, entry.propertyName, entry.virtualValue)
			continue
		end
		ForwardSyncPolicy.validateInstance(instanceMap.forwardSyncPolicy, targetInstance)
		ForwardSyncPolicy.validateAssignment(
			instanceMap.forwardSyncPolicy,
			entry.instance,
			entry.propertyName,
			targetInstance
		)
		if cooperative then
			instanceMap:pauseInstance(entry.instance)
		end
		local finish = if beforeAssignment ~= nil
			then beforeAssignment(entry.instance, entry.propertyName, targetInstance)
			else nil
		local success = setProperty(entry.instance, entry.propertyName, targetInstance, instanceMap)
		if finish ~= nil then
			finish(success)
		end
		if not success then
			markFailed(entry.id, entry.propertyName, entry.virtualValue)
		end
	end
end

return {
	reifyInstance = reifyInstance,
	applyDeferredRefs = applyDeferredRefs,
}
