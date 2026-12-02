--[[

ForwardSyncPolicy

Enforces the exact Studio-only child boundary before matching, inspection or mutation.
The server policy belongs to one connection and never changes plugin preferences.

--]]

const ForwardSyncPolicy = {}
const PROTOCOL_VERSION = 15

const function validSegment(value)
	return type(value) == "string"
		and #value > 0
		and value ~= "."
		and value ~= ".."
		and value:match("^%s") == nil
		and value:match("%s$") == nil
		and value:find("[/\\%z]") == nil
end

function ForwardSyncPolicy.validateInfo(info)
	assert(type(info) == "table", "Forward sync requires server information.")
	const policy = info.forwardSyncPolicy
	if policy == nil then
		assert(info.protocolVersion ~= PROTOCOL_VERSION, "The protected forward-sync policy is missing.")
		return nil
	end
	assert(info.protocolVersion == PROTOCOL_VERSION, "The protected forward-sync protocol is incompatible.")
	assert(info.syncDirection == "fs-to-studio", "Protected forward sync requires a fixed filesystem-only direction.")
	assert(type(policy) == "table", "The protected forward-sync policy is malformed.")
	assert(type(policy.requireInitialConfirmation) == "boolean", "The initial confirmation requirement is malformed.")
	assert(type(policy.excludedChildren) == "table", "Studio-only child exclusions must be an array.")
	const exclusions = {}
	const seen = {}
	local count = 0
	for index, exclusion in policy.excludedChildren do
		assert(
			type(index) == "number" and index % 1 == 0 and index >= 1,
			"Studio-only child exclusions must be an array."
		)
		assert(
			type(exclusion) == "table" and validSegment(exclusion.service) and validSegment(exclusion.child),
			"A Studio-only exclusion must contain exact service and child names."
		)
		count += 1
		const children = seen[exclusion.service] or {}
		seen[exclusion.service] = children
		assert(not children[exclusion.child], "Studio-only child exclusions must not repeat.")
		children[exclusion.child] = true
		exclusions[index] = table.freeze({ service = exclusion.service, child = exclusion.child })
	end
	assert(count == #exclusions, "Studio-only child exclusions must be a contiguous array.")
	for index = 1, count do
		assert(exclusions[index] ~= nil, "Studio-only child exclusions must be a contiguous array.")
	end
	return table.freeze({
		excludedChildren = table.freeze(exclusions),
		requireInitialConfirmation = policy.requireInitialConfirmation,
	})
end

function ForwardSyncPolicy.new(info, root)
	const raw = ForwardSyncPolicy.validateInfo(info)
	if raw == nil then
		return nil
	end
	const services = {}
	for _, exclusion in raw.excludedChildren do
		const children = services[exclusion.service] or {}
		services[exclusion.service] = children
		children[exclusion.child] = true
	end
	return { Raw = raw, Root = root, Services = services, ExcludedRoots = {} }
end

function ForwardSyncPolicy.excludesChild(policy, parent, child)
	if policy == nil then
		return false
	end
	if policy.ExcludedRoots[child] then
		return true
	end
	if parent.Parent ~= policy.Root then
		return false
	end
	const children = policy.Services[parent.Name]
	if children ~= nil and children[child.Name] == true then
		policy.ExcludedRoots[child] = true
		return true
	end
	return false
end

function ForwardSyncPolicy.excludesInstance(policy, instance)
	if policy == nil then
		return false
	end
	if typeof(instance) == "Instance" then
		for protected in policy.ExcludedRoots do
			if instance == protected or instance:IsDescendantOf(protected) then
				return true
			end
		end
	end
	local current = instance
	while current ~= nil and current ~= policy.Root do
		if policy.ExcludedRoots[current] then
			return true
		end
		const parent = current.Parent
		if parent ~= nil and ForwardSyncPolicy.excludesChild(policy, parent, current) then
			return true
		end
		current = parent
	end
	return false
end

const function isProtectedAncestor(policy, instance)
	return instance == policy.Root or (instance.Parent == policy.Root and policy.Services[instance.Name] ~= nil)
end

function ForwardSyncPolicy.validatePublication(policy, parent, name)
	if policy == nil or parent == nil then
		return
	end
	assert(
		not ForwardSyncPolicy.excludesInstance(policy, parent),
		"A publication would enter a protected Studio-only subtree."
	)
	if parent.Parent == policy.Root then
		const excluded = policy.Services[parent.Name]
		assert(excluded == nil or not excluded[name], "A publication would create a protected Studio-only child.")
	end
end

function ForwardSyncPolicy.validateInstance(policy, instance)
	assert(
		not ForwardSyncPolicy.excludesInstance(policy, instance),
		"A mutation targets a protected Studio-only subtree."
	)
end

function ForwardSyncPolicy.validateAssignment(policy, instance, propertyName, value)
	if policy == nil then
		return
	end
	ForwardSyncPolicy.validateInstance(policy, instance)
	if isProtectedAncestor(policy, instance) then
		assert(
			propertyName ~= "Parent" and (propertyName ~= "Name" or instance == policy.Root),
			"A structural assignment would move or rename a protected Studio ancestor."
		)
	end
	if propertyName == "Parent" and value ~= nil then
		assert(
			not ForwardSyncPolicy.excludesInstance(policy, value),
			"A structural assignment would enter a protected Studio-only subtree."
		)
		assert(
			not ForwardSyncPolicy.excludesChild(policy, value, instance),
			"A structural assignment would create a protected Studio-only child."
		)
	elseif propertyName == "Name" and instance.Parent ~= nil and instance.Parent.Parent == policy.Root then
		const excluded = policy.Services[instance.Parent.Name]
		assert(
			excluded == nil or not excluded[value],
			"A structural assignment would create a protected Studio-only child."
		)
	end
end

function ForwardSyncPolicy.validateVirtual(policy, instances, rootId, step)
	if policy == nil then
		return
	end
	step = step or function() end
	const root = assert(instances[rootId], "The served root is missing.")
	for serviceName, excluded in policy.Services do
		local matches = 0
		local mappedClassName
		for _, serviceId in root.Children do
			step()
			const service = assert(instances[serviceId], "A served service is missing.")
			if service.Name ~= serviceName then
				continue
			end
			matches += 1
			mappedClassName = service.ClassName
			for _, childId in service.Children do
				step()
				const child = assert(instances[childId], "A served child is missing.")
				assert(not excluded[child.Name], "The filesystem tree overlaps a protected Studio-only child.")
			end
		end
		assert(matches == 1, "A protected Studio service must have exactly one served mapping.")
		local existing = 0
		for _, service in policy.Root:GetChildren() do
			step()
			if service.Name == serviceName then
				existing += 1
				assert(
					service.ClassName == mappedClassName,
					"A protected Studio service has an incompatible class mapping."
				)
			end
		end
		assert(existing <= 1, "A protected Studio service has ambiguous existing mappings.")
	end
end

function ForwardSyncPolicy.validateRemoval(policy, instance)
	if policy == nil then
		return
	end
	assert(
		not ForwardSyncPolicy.excludesInstance(policy, instance) and not isProtectedAncestor(policy, instance),
		"A removal would touch a protected Studio-only subtree or its ancestor."
	)
	for protected in policy.ExcludedRoots do
		assert(not protected:IsDescendantOf(instance), "A protected Studio-only subtree entered a removal target.")
	end
end

function ForwardSyncPolicy.validatePatch(policy, patch, instanceMap, step)
	if policy == nil then
		return
	end
	step = step or function() end
	const updates = {}
	for _, update in patch.updated do
		step()
		updates[update.id] = update
		const instance = instanceMap.fromIds[update.id]
		if instance ~= nil then
			if update.changedClassName ~= nil then
				ForwardSyncPolicy.validateRemoval(policy, instance)
			end
			assert(
				not ForwardSyncPolicy.excludesInstance(policy, instance),
				"A patch targets a protected Studio-only child."
			)
			if isProtectedAncestor(policy, instance) then
				const properties = update.changedProperties or {}
				assert(
					update.changedClassName == nil
						and update.changedParent == nil
						and properties.Parent == nil
						and properties.Name == nil,
					"A patch would replace or move a protected Studio ancestor."
				)
				assert(
					instance == policy.Root or update.changedName == nil,
					"A patch would rename a protected Studio service."
				)
			end
		end
	end
	for _, removed in patch.removed do
		step()
		const instance = if typeof(removed) == "Instance" then removed else instanceMap.fromIds[removed]
		if instance ~= nil then
			ForwardSyncPolicy.validateRemoval(policy, instance)
		end
	end
	const function descriptor(id)
		const added = patch.added[id]
		if added ~= nil then
			return added.Name, added.Parent
		end
		const instance = instanceMap.fromIds[id]
		assert(instance ~= nil, "A protected forward-sync patch has an unknown ancestor.")
		const update = updates[id]
		return if update and update.changedName ~= nil then update.changedName else instance.Name,
			if update and update.changedParent ~= nil
				then update.changedParent
				else instanceMap.fromInstances[instance.Parent]
	end
	const function validatePath(id)
		local current = id
		local belowName = nil
		const visited = {}
		while current ~= nil do
			step()
			assert(not visited[current], "A protected forward-sync patch has cyclic ancestry.")
			visited[current] = true
			if instanceMap.fromIds[current] == policy.Root then
				return
			end
			const name, parentId = descriptor(current)
			if instanceMap.fromIds[parentId] == policy.Root then
				const excluded = policy.Services[name]
				assert(
					excluded == nil or belowName == nil or not excluded[belowName],
					"The filesystem patch overlaps a protected Studio-only child."
				)
			end
			belowName = name
			current = parentId
		end
	end
	for id in patch.added do
		validatePath(id)
	end
	for _, update in patch.updated do
		validatePath(update.id)
	end
end

function ForwardSyncPolicy.visitDescendants(policy, root, step, visit)
	assert(type(step) == "function" and type(visit) == "function", "A descendant walk requires callbacks.")
	step()
	assert(
		not ForwardSyncPolicy.excludesInstance(policy, root),
		"A source walk reached a protected Studio-only subtree."
	)
	const pending = { { Instance = root, Children = root:GetChildren(), Index = 1 } }
	while #pending > 0 do
		step()
		const frame = pending[#pending]
		const child = frame.Children[frame.Index]
		if child == nil then
			table.remove(pending)
			continue
		end
		frame.Index += 1
		assert(
			not ForwardSyncPolicy.excludesChild(policy, frame.Instance, child),
			"A source walk reached a protected Studio-only child."
		)
		assert(
			not ForwardSyncPolicy.excludesInstance(policy, child),
			"A source walk reached a protected Studio-only subtree."
		)
		if visit(child) == false then
			return false
		end
		step()
		assert(
			not ForwardSyncPolicy.excludesInstance(policy, child),
			"A source walk entered a protected Studio-only subtree."
		)
		table.insert(pending, { Instance = child, Children = child:GetChildren(), Index = 1 })
	end
	return true
end

return ForwardSyncPolicy
