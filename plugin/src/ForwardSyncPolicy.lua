--[[

ForwardSyncPolicy

Enforces the exact Studio-only child boundary before matching, inspection or mutation.
The server policy belongs to one connection and never changes plugin preferences.

--]]

const Packages = script.Parent.Parent.Packages
const RbxDom = require(Packages.RbxDom)
const ReflectionDatabase = require(Packages.RbxDom.database)
const ScriptEditorService = game:GetService("ScriptEditorService")

const ForwardSyncPolicy = {}
const PROTOCOL_VERSION = 18
const MAX_PHYSICAL_MEMBERS = 256
const MAX_PHYSICAL_CHECKS = 4096
const PHYSICAL_BUDGET = 0.1
const removalProperties = {}

-- Unlike diff's fuzzy equality, removal evidence must retain exact component values,
-- including signed zero, NaN and actual Instance identities. Never encode references.
function ForwardSyncPolicy.removalValuesEqual(left, right, check)
	if check ~= nil then
		check()
	end
	const kind = typeof(left)
	if kind ~= typeof(right) then
		return false
	end
	if kind == "number" then
		return (left ~= left and right ~= right) or (left == right and (left ~= 0 or 1 / left == 1 / right))
	elseif kind == "table" then
		for key, value in left do
			if not ForwardSyncPolicy.removalValuesEqual(value, right[key], check) then
				return false
			end
		end
		for key in right do
			if check ~= nil then
				check()
			end
			if left[key] == nil then
				return false
			end
		end
		return true
	end
	local a, b
	if kind == "Vector2" or kind == "Vector2int16" or kind == "UDim2" then
		a, b = { left.X, left.Y }, { right.X, right.Y }
	elseif kind == "Vector3" or kind == "Vector3int16" then
		a, b = { left.X, left.Y, left.Z }, { right.X, right.Y, right.Z }
	elseif kind == "Color3" then
		a, b = { left.R, left.G, left.B }, { right.R, right.G, right.B }
	elseif kind == "CFrame" then
		a, b = { left:GetComponents() }, { right:GetComponents() }
	elseif kind == "UDim" then
		a, b = { left.Scale, left.Offset }, { right.Scale, right.Offset }
	elseif kind == "Rect" or kind == "NumberRange" then
		a, b = { left.Min, left.Max }, { right.Min, right.Max }
	elseif kind == "Ray" then
		a, b = { left.Origin, left.Direction }, { right.Origin, right.Direction }
	elseif kind == "NumberSequence" or kind == "ColorSequence" then
		a, b = left.Keypoints, right.Keypoints
	elseif kind == "NumberSequenceKeypoint" then
		a, b = { left.Time, left.Value, left.Envelope }, { right.Time, right.Value, right.Envelope }
	elseif kind == "ColorSequenceKeypoint" then
		a, b = { left.Time, left.Value }, { right.Time, right.Value }
	elseif kind == "PhysicalProperties" then
		a = {
			left.Density,
			left.Friction,
			left.Elasticity,
			left.FrictionWeight,
			left.ElasticityWeight,
			left.AcousticAbsorption,
		}
		b = {
			right.Density,
			right.Friction,
			right.Elasticity,
			right.FrictionWeight,
			right.ElasticityWeight,
			right.AcousticAbsorption,
		}
	elseif kind == "Font" then
		a, b = { left.Family, left.Weight, left.Style }, { right.Family, right.Weight, right.Style }
	elseif kind == "buffer" then
		if buffer.len(left) ~= buffer.len(right) then
			return false
		end
		for index = 0, buffer.len(left) - 1 do
			if check ~= nil then
				check()
			end
			if buffer.readu8(left, index) ~= buffer.readu8(right, index) then
				return false
			end
		end
		return true
	else
		assert(
			kind == "nil"
				or kind == "boolean"
				or kind == "string"
				or kind == "Instance"
				or kind == "EnumItem"
				or kind == "BrickColor"
				or kind == "Axes"
				or kind == "Faces"
				or kind == "Content"
				or kind == "SecurityCapabilities"
				or kind == "UniqueId",
			`Removal observation does not support values of type "{kind}". Detachment was refused.`
		)
		return left == right
	end
	return ForwardSyncPolicy.removalValuesEqual(a, b, check)
end

const function propertiesForRemoval(className, step)
	if removalProperties[className] ~= nil then
		return removalProperties[className]
	end
	const properties, unavailable, seen = {}, {}, {}
	local current = className
	while current ~= nil do
		step()
		const class = assert(
			ReflectionDatabase.Classes[current],
			`Removal observation has no reflection metadata for "{current}". Detachment was refused.`
		)
		for name in class.Properties do
			step()
			const descriptor = assert(
				RbxDom.findCanonicalPropertyDescriptor(className, name),
				`Removal observation cannot resolve "{className}.{name}". Detachment was refused.`
			)
			if seen[descriptor.name] then
				continue
			end
			seen[descriptor.name] = true
			if
				descriptor.scriptability == "Read"
				or descriptor.scriptability == "ReadWrite"
				or descriptor.scriptability == "Custom"
			then
				table.insert(properties, descriptor.name)
			else
				table.insert(unavailable, descriptor.name)
			end
		end
		current = class.Superclass
	end
	table.sort(properties)
	table.sort(unavailable)
	const result = { Properties = properties, Unavailable = unavailable }
	removalProperties[className] = result
	return result
end

function ForwardSyncPolicy.readRemovalProperty(policy, instance, property, check)
	if check ~= nil then
		check()
	end
	ForwardSyncPolicy.validateRemoval(policy, instance, check)
	local success, value
	if property == "Source" then
		-- Keep editor text behind the same immediate ancestry guard as every read.
		success, value = pcall(ScriptEditorService.GetEditorSource, ScriptEditorService, instance)
	else
		const ok, readable, result = pcall(RbxDom.readProperty, instance, property)
		success, value = ok and readable, if ok then result else readable
	end
	ForwardSyncPolicy.validateRemoval(policy, instance, check)
	if check ~= nil then
		check()
	end
	assert(success, `Removal observation could not read "{property}". Detachment was refused. {tostring(value)}`)
	return value
end

function ForwardSyncPolicy.captureRemoval(policy, instance, step)
	step = step or function() end
	ForwardSyncPolicy.validateRemoval(policy, instance)
	const className = instance.ClassName
	const descriptors = propertiesForRemoval(className, step)
	ForwardSyncPolicy.validateRemoval(policy, instance)
	const values = {}
	for _, property in descriptors.Properties do
		step()
		const value = ForwardSyncPolicy.readRemovalProperty(policy, instance, property)
		assert(
			ForwardSyncPolicy.removalValuesEqual(value, value, step),
			"Removal observation could not retain a value."
		)
		values[property] = value
	end
	-- Collection yields are permitted, but none can authorize a protected read afterward.
	ForwardSyncPolicy.validateRemoval(policy, instance)
	return {
		ClassName = className,
		Properties = descriptors.Properties,
		Values = values,
		Unavailable = descriptors.Unavailable,
	}
end

function ForwardSyncPolicy.canonicalRemovalProperty(instance, property)
	const descriptor = RbxDom.findCanonicalPropertyDescriptor(instance.ClassName, property)
	assert(descriptor ~= nil, `Removal observation cannot resolve property "{property}". Detachment was refused.`)
	return descriptor.name
end

-- Predict only this instance's documented color and rigid-transform projections.
-- A detached Part normalizes floats/Euler angles exactly as the engine does, without
-- reading back arbitrary live state. Joined parts, descendant attachments and other
-- engine side effects are deliberately not authorized by this contract.
function ForwardSyncPolicy.removalWriteEffects(instance, property, value, previous)
	const effects = { [property] = { if type(value) == "table" then table.clone(value) else value } }
	if not instance:IsA("BasePart") then
		return effects
	end
	const color = property == "Color" or property == "BrickColor" or property == "brickColor"
	const transform = property == "CFrame"
		or property == "Position"
		or property == "Orientation"
		or property == "Rotation"
	if not color and not transform then
		return effects
	end
	const probe = Instance.new("Part")
	const success, problem = pcall(function()
		if transform then
			probe.CFrame = previous.CFrame
		end
		probe[property] = value
		if color then
			effects.Color = { probe.Color }
			effects.BrickColor = { probe.BrickColor }
			if previous.brickColor ~= nil then
				effects.brickColor = { probe.brickColor }
			end
		else
			for _, projection in { "CFrame", "Orientation", "Position", "Rotation" } do
				effects[projection] = { probe[projection] }
			end
			-- Extents and assembly centers follow the same rigid transform if they
			-- change. Assembly bookkeeping may also remain unchanged outside Workspace.
			if previous.ExtentsCFrame ~= nil then
				effects.ExtentsCFrame = {
					if previous.ExtentsCFrame == previous.CFrame
						then probe.CFrame
						else probe.CFrame * previous.CFrame:ToObjectSpace(previous.ExtentsCFrame),
				}
			end
			if previous.AssemblyCenterOfMass ~= nil then
				effects.AssemblyCenterOfMass = {
					if previous.AssemblyCenterOfMass == previous.CFrame.Position
						then probe.Position
						else probe.CFrame:PointToWorldSpace(
							previous.CFrame:PointToObjectSpace(previous.AssemblyCenterOfMass)
						),
				}
			end
		end
	end)
	probe:Destroy()
	assert(success, problem)
	return effects
end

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

function ForwardSyncPolicy.excludesChild(policy, parent, child, check)
	if policy == nil then
		return false
	end
	if check ~= nil then
		check()
	end
	if policy.ExcludedRoots[child] or policy.ExcludedRoots[parent] then
		return true
	end
	-- The supplied parent may be a destination or a stale enumeration. Only
	-- matching current pairs are safe to classify without another ancestry check.
	if child.Parent ~= parent then
		assert(
			not ForwardSyncPolicy.excludesInstance(policy, child, check),
			"A retained Studio child entered a protected subtree before classification."
		)
	end
	if parent.Parent ~= policy.Root then
		return false
	end
	const children = policy.Services[parent.Name]
	if children ~= nil and children[child.Name] == true then
		if child.Parent == parent then
			policy.ExcludedRoots[child] = true
		end
		return true
	end
	return false
end

function ForwardSyncPolicy.excludesInstance(policy, instance, check)
	if policy == nil then
		return false
	end
	if typeof(instance) == "Instance" then
		for protected in policy.ExcludedRoots do
			if check ~= nil then
				check()
			end
			if instance == protected or instance:IsDescendantOf(protected) then
				return true
			end
		end
	end
	local current = instance
	while current ~= nil and current ~= policy.Root do
		if check ~= nil then
			check()
		end
		if policy.ExcludedRoots[current] then
			return true
		end
		const parent = current.Parent
		if parent ~= nil and ForwardSyncPolicy.excludesChild(policy, parent, current, check) then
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

function ForwardSyncPolicy.validateAssignment(policy, instance, propertyName, value, check)
	if policy == nil then
		return
	end
	assert(
		not ForwardSyncPolicy.excludesInstance(policy, instance, check),
		"A mutation targets a protected Studio-only subtree."
	)
	if isProtectedAncestor(policy, instance) then
		assert(
			propertyName ~= "Parent" and (propertyName ~= "Name" or instance == policy.Root),
			"A structural assignment would move or rename a protected Studio ancestor."
		)
	end
	if propertyName == "Parent" and value ~= nil then
		assert(
			not ForwardSyncPolicy.excludesInstance(policy, value, check),
			"A structural assignment would enter a protected Studio-only subtree."
		)
		assert(
			not ForwardSyncPolicy.excludesChild(policy, value, instance, check),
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

-- All physical checks and the final native write must share a non-yielding window.
-- Returned identities from BasePart connectivity are never inspected, even when mapped.
-- GetJoints only reports ACTIVE simulation links, so an empty query cannot authorize
-- moving an existing part between Workspace/WorldModel containers (including nil).
const function validatePhysicalBoundary(instanceMap, instance, propertyName, value, owned, policy, check)
	if ForwardSyncPolicy.excludesInstance(policy, instance, check) then
		return "A physical assignment targets a protected Studio-only subtree. Assignment was refused.", check
	end
	const descriptor = RbxDom.findCanonicalPropertyDescriptor(instance.ClassName, propertyName)
	const canonical = if descriptor ~= nil then descriptor.name else propertyName
	ForwardSyncPolicy.validateAssignment(policy, instance, canonical, value, check)
	const property = string.lower(canonical)
	if property == "destroy" then
		ForwardSyncPolicy.validateRemoval(policy, instance, check)
		assert(instance.Parent == nil, "Construction cleanup reached a published instance. Destruction was refused.")
	end
	if instance:IsA("Model") and property == "scale" then
		return "Recursive Model scaling is unsupported in protected sessions. Assignment was refused.", check
	end
	const mapped = instanceMap.fromInstances
	const function managedPublic(part)
		check()
		-- Membership precedes ALL endpoint/member ancestry or payload access.
		return type(mapped) == "table"
			and rawget(mapped, part) ~= nil
			and not ForwardSyncPolicy.excludesInstance(policy, part, check)
	end
	const function connectedParts(part)
		check()
		-- Catch only native failure, never cancellation/budget errors or identities.
		const success, parts = pcall(function()
			return part:GetConnectedParts(true)
		end)
		check()
		if not success or type(parts) ~= "table" or getmetatable(parts) ~= nil then
			return nil
		end
		return parts
	end
	local members = 0
	const function validateJoint(joint, endpointWrite)
		const endpoints = { joint.Part0, joint.Part1, if endpointWrite then value else nil }
		for index = 1, 3 do
			const endpoint = endpoints[index]
			if endpoint ~= nil and not managedPublic(endpoint) then
				return "A rigid-joint endpoint is not known managed-public. Assignment was refused."
			end
		end
		const seen = {}
		for index = 1, 3 do
			const endpoint = endpoints[index]
			if endpoint == nil or seen[endpoint] then
				continue
			end
			seen[endpoint] = true
			const parts = connectedParts(endpoint)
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
		return nil
	end
	const function validatePart(part)
		if part == owned then
			-- Only createPublicInstance can supply this exact, immediately constructed
			-- empty identity. No caller callback, properties, references or yield intervenes.
			return nil
		end
		const parts = connectedParts(part)
		if parts == nil then
			return "The physical connectivity boundary is unsupported. Assignment was refused."
		end
		if next(parts) ~= nil then
			return "Joined BasePart writes are unsupported in protected sessions. Assignment was refused."
		end
		return nil
	end
	const function simulationContainer(node)
		while node ~= nil do
			check()
			assert(
				not ForwardSyncPolicy.excludesInstance(policy, node, check),
				"A simulation boundary reached a protected Studio-only subtree. Assignment was refused."
			)
			if node:IsA("WorldRoot") then
				return node
			end
			node = node.Parent
		end
		return nil
	end
	if property == "parent" or property == "destroy" then
		const oldContainer = simulationContainer(instance.Parent)
		const newContainer = simulationContainer(value)
		const pending = { instance }
		local visited = 0
		while #pending > 0 do
			check()
			const current = table.remove(pending)
			-- Never traverse or read the payload of an excluded root/descendant.
			assert(
				not ForwardSyncPolicy.excludesInstance(policy, current, check),
				"A physical subtree contains protected Studio-only content. Assignment was refused."
			)
			visited += 1
			if visited > MAX_PHYSICAL_MEMBERS then
				return "The physical subtree exceeded its member limit. Assignment was refused.", check
			end
			local refusal
			if current:IsA("BasePart") then
				-- Destroy can clear latent incoming endpoint references even while detached.
				if property == "destroy" then
					return "BasePart destruction cannot verify latent incoming links in protected sessions. Cleanup was refused.",
						check
				end
				if oldContainer ~= newContainer and current ~= owned then
					return "Existing BasePart simulation-container changes are unsupported because latent incoming links cannot be verified. Assignment was refused.",
						check
				end
				refusal = validatePart(current)
			elseif current:IsA("JointInstance") or current:IsA("WeldConstraint") then
				refusal = validateJoint(current, false)
			elseif current:IsA("Constraint") or current:IsA("Attachment") then
				return "This physical subtree activation boundary is unsupported. Assignment was refused.", check
			end
			if refusal ~= nil then
				return refusal, check
			end
			check()
			const success, children = pcall(function()
				return current:GetChildren()
			end)
			check()
			if not success or type(children) ~= "table" or getmetatable(children) ~= nil then
				return "The physical subtree boundary is unsupported. Assignment was refused.", check
			end
			for _, child in children do
				check()
				if visited + #pending >= MAX_PHYSICAL_MEMBERS then
					return "The physical subtree exceeded its member limit. Assignment was refused.", check
				end
				table.insert(pending, child)
			end
		end
	elseif instance:IsA("BasePart") then
		-- Every BasePart property is conservative, including all velocity aliases and
		-- canonical descriptors. Another transform-only allowlist is not a safe fence.
		const refusal = validatePart(instance)
		if refusal ~= nil then
			return refusal, check
		end
	elseif instance:IsA("JointInstance") or instance:IsA("WeldConstraint") then
		-- Every joint write needs the same fence, including motor-specific scalar setters.
		const endpointWrite = property == "part0" or property == "part1"
		const refusal = validateJoint(instance, endpointWrite)
		if refusal ~= nil then
			return refusal, check
		end
	elseif instance:IsA("Constraint") or instance:IsA("Attachment") then
		-- Scalar writes can activate or move links just as structural publication can.
		return "This physical scalar assignment boundary is unsupported. Assignment was refused.", check
	end
	check()
	return nil, check
end

const function physicalBoundary(instanceMap, instance, propertyName, value, owned)
	const policy = instanceMap.forwardSyncPolicy
	if policy == nil then
		return nil, function() end, function() end
	end
	local checks = 0
	const deadline = os.clock() + PHYSICAL_BUDGET
	const function check()
		checks += 1
		assert(
			checks <= MAX_PHYSICAL_CHECKS and os.clock() < deadline,
			"Physical assignment verification exceeded its synchronous budget. Assignment was refused."
		)
	end
	const refusal = validatePhysicalBoundary(instanceMap, instance, propertyName, value, owned, policy, check)
	if refusal ~= nil then
		return refusal, check
	end
	-- Custom writers can invoke synchronous engine listeners between accesses. Retain
	-- this authorization's policy and cumulative budget, not a fresh map policy/window.
	return nil,
		check,
		function()
			check()
			const problem = validatePhysicalBoundary(instanceMap, instance, propertyName, value, owned, policy, check)
			assert(problem == nil, problem)
			check()
		end
end

function ForwardSyncPolicy.physicalBoundary(instanceMap, instance, propertyName, value)
	return physicalBoundary(instanceMap, instance, propertyName, value, nil)
end

const function assignStructuralProperty(instanceMap, instance, propertyName, value, owned)
	const refusal, check = physicalBoundary(instanceMap, instance, propertyName, value, owned)
	assert(refusal == nil, refusal)
	check()
	instance[propertyName] = value
end

function ForwardSyncPolicy.assignStructuralProperty(instanceMap, instance, propertyName, value)
	assignStructuralProperty(instanceMap, instance, propertyName, value, nil)
end

-- The proof is lexical and cannot be acquired from an unparented or mapped identity.
-- Publish before any property work, callbacks or yields can expose this new identity.
function ForwardSyncPolicy.createPublicInstance(instanceMap, className, name, parent)
	const success, instance = pcall(Instance.new, className)
	if not success then
		return false, instance
	end
	assignStructuralProperty(instanceMap, instance, "Name", name, instance)
	assignStructuralProperty(instanceMap, instance, "Parent", parent, instance)
	return true, instance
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
			assert(
				not ForwardSyncPolicy.excludesInstance(policy, service),
				"A retained Studio service candidate entered a protected subtree."
			)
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

-- Class swaps destroy the old identity just as explicit removals do. Keep preview
-- collection and execution on the same target set, deduplicated by physical identity.
function ForwardSyncPolicy.visitDestructiveTargets(patch, instanceMap, step, visit)
	assert(type(step) == "function" and type(visit) == "function", "A destructive-target walk requires callbacks.")
	const seen = {}
	const function consider(instance)
		if instance ~= nil and not seen[instance] then
			seen[instance] = true
			visit(instance)
		end
	end
	for _, removed in patch.removed do
		step()
		consider(if type(removed) == "string" then instanceMap.fromIds[removed] else removed)
	end
	for _, update in patch.updated do
		step()
		if update.changedClassName ~= nil then
			consider(instanceMap.fromIds[update.id])
		end
	end
end

function ForwardSyncPolicy.validateRemoval(policy, instance, check)
	if policy == nil then
		return
	end
	assert(
		not ForwardSyncPolicy.excludesInstance(policy, instance, check) and not isProtectedAncestor(policy, instance),
		"A removal would touch a protected Studio-only subtree or its ancestor."
	)
	for protected in policy.ExcludedRoots do
		if check ~= nil then
			check()
		end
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
		assert(
			not ForwardSyncPolicy.excludesInstance(policy, instance),
			"A patch ancestor moved into a protected Studio-only subtree."
		)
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
