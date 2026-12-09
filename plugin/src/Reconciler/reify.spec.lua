return function()
	local reify = require(script.Parent.reify)
	local reifyInstance, applyDeferredRefs = reify.reifyInstance, reify.applyDeferredRefs

	local PatchSet = require(script.Parent.Parent.PatchSet)
	local InstanceMap = require(script.Parent.Parent.InstanceMap)
	local setProperty = require(script.Parent.setProperty)

	local function physicalFixture(className)
		local root = {
			IsA = function()
				return false
			end,
		}
		local state = { ClassName = className, Parent = root }
		local children = {}
		local writes, queries = 0, 0
		local connected = {}
		local instance = setmetatable({}, {
			__index = function(_, key)
				if key == "IsA" then
					return function(_, class)
						return class == className
							or (class == "BasePart" and className == "Part")
							or (
								class == "JointInstance"
								and (className == "Weld" or className == "Motor" or className == "Motor6D")
							)
					end
				elseif key == "FindFirstAncestorWhichIsA" then
					return function(_, ancestorClass)
						expect(ancestorClass).to.equal("WorldRoot")
						return nil
					end
				elseif key == "GetDescendants" then
					return function()
						return children
					end
				elseif key == "GetChildren" then
					return function()
						return children
					end
				elseif key == "GetConnectedParts" then
					return function(_, recursive)
						expect(recursive).to.equal(true)
						queries += 1
						return connected
					end
				end
				return state[key]
			end,
			__newindex = function(_, key, value)
				writes += 1
				state[key] = value
			end,
		})
		return {
			Instance = instance,
			State = state,
			Connected = connected,
			Children = children,
			Map = {
				fromInstances = { [instance] = "PUBLIC" },
				forwardSyncPolicy = { Root = root, Services = {}, ExcludedRoots = {} },
			},
			Writes = function()
				return writes
			end,
			Queries = function()
				return queries
			end,
		}
	end

	const function jointedFixture()
		const world = Instance.new("WorldModel")
		const model = Instance.new("Model")
		const root = Instance.new("Part")
		root.Name = "HumanoidRootPart"
		root.Anchored = true
		root.CFrame = CFrame.new(10, 5, 0)
		root.Parent = model
		const torso = Instance.new("Part")
		torso.Name = "Torso"
		torso.CFrame = root.CFrame
		torso.Parent = model
		const joint = Instance.new("Motor6D")
		joint.Part0 = root
		joint.Part1 = torso
		joint.Parent = root
		model.PrimaryPart = root
		model.Parent = world
		world.Parent = workspace
		return { Root = root, Torso = torso, World = world }
	end

	local function privateIdentity()
		return setmetatable({}, {
			__index = function()
				error("A protected or unknown identity must not be inspected.")
			end,
			__tostring = function()
				error("A protected or unknown identity must not be printed.")
			end,
		})
	end

	it(
		"should refuse joined BasePart writes including velocity aliases without inspecting connected identities",
		function()
			local fixture = physicalFixture("Part")
			local private = privateIdentity()
			fixture.Connected[1] = private
			local properties = {
				"CFrame",
				"Position",
				"Orientation",
				"Rotation",
				"cframe",
				"position",
				"AssemblyLinearVelocity",
				"AssemblyAngularVelocity",
				"Velocity",
				"RotVelocity",
				"velocity",
				"Anchored",
				"Size",
				"Color",
			}
			for _, property in properties do
				local success, problem = setProperty(fixture.Instance, property, CFrame.new(), fixture.Map)
				expect(success).to.equal(false)
				expect(problem.details.message:find("Joined BasePart writes", 1, true) ~= nil).to.equal(true)
			end
			local public = physicalFixture("Part")
			fixture.Connected[1] = public.Instance
			fixture.Map.fromInstances[public.Instance] = "CONNECTED_PUBLIC"
			expect(setProperty(fixture.Instance, "CFrame", CFrame.new(), fixture.Map)).to.equal(false)
			expect(fixture.Queries()).to.equal(#properties + 1)
			expect(fixture.Writes()).to.equal(0)
		end
	)

	it("should refuse legacy custom descriptors before attribute or tag writes but retain ordinary sessions", function()
		local RbxDom = require(script.Parent.Parent.Parent.Packages.RbxDom)
		local findDescriptor = RbxDom.findCanonicalPropertyDescriptor
		local instance = Instance.new("Folder")
		local collection = game:GetService("CollectionService")
		instance:SetAttribute("Keep", "sentinel")
		collection:AddTag(instance, "Keep")
		local reads, writes = 0, 0
		-- Model the old public API, whose writer silently ignores extra arguments.
		RbxDom.findCanonicalPropertyDescriptor = function(className, propertyName)
			local descriptor = findDescriptor(className, propertyName)
			return {
				name = descriptor.name,
				scriptability = descriptor.scriptability,
				read = function(_, target)
					reads += 1
					return descriptor:read(target)
				end,
				write = function(_, target, value)
					writes += 1
					return descriptor:write(target, value)
				end,
			}
		end
		local success, problem = pcall(function()
			local map = { forwardSyncPolicy = { Root = instance, Services = {}, ExcludedRoots = {} } }
			local written, refusal = setProperty(instance, "Attributes", { New = "value" }, map)
			expect(written).to.equal(false)
			expect(refusal.details.propertyName).to.equal("Attributes")
			expect(refusal.details.message).to.equal("Protected custom property writes require guarded DOM support.")
			local tagged, tagRefusal = setProperty(instance, "Tags", { "New" }, map)
			expect(tagged).to.equal(false)
			expect(tagRefusal.details.propertyName).to.equal("Tags")
			expect(tagRefusal.details.message).to.equal(refusal.details.message)
			expect(reads).to.equal(0)
			expect(writes).to.equal(0)
			expect(instance:GetAttribute("Keep")).to.equal("sentinel")
			expect(instance:GetAttribute("New")).to.equal(nil)
			expect(collection:HasTag(instance, "Keep")).to.equal(true)
			expect(collection:HasTag(instance, "New")).to.equal(false)

			map.forwardSyncPolicy = nil
			expect(setProperty(instance, "Attributes", { New = "value" }, map)).to.equal(true)
			expect(setProperty(instance, "Tags", { "New" }, map)).to.equal(true)
			expect(writes).to.equal(2)
			expect(instance:GetAttribute("Keep")).to.equal(nil)
			expect(instance:GetAttribute("New")).to.equal("value")
			expect(collection:HasTag(instance, "Keep")).to.equal(false)
			expect(collection:HasTag(instance, "New")).to.equal(true)
		end)
		RbxDom.findCanonicalPropertyDescriptor = findDescriptor
		instance:Destroy()
		assert(success, problem)
	end)

	it("should fence custom attribute accesses after an immediate listener moves the target", function()
		for _, desired in { { First = "new", Second = "new" }, {} } do
			local fixture = physicalFixture("Folder")
			local root = fixture.Map.forwardSyncPolicy.Root
			local storage = { Name = "ServerStorage", Parent = root }
			local private = { Name = "LocalConfig", Parent = storage }
			fixture.Map.forwardSyncPolicy.Services.ServerStorage = { LocalConfig = true }
			local attributes = { Keep = "sentinel", Other = "sentinel" }
			local reads, writes = 0, 0
			local atProtection
			local function attributeChanged()
				fixture.State.Parent = private
				atProtection = table.clone(attributes)
			end
			fixture.State.GetAttributes = function()
				reads += 1
				return table.clone(attributes)
			end
			fixture.State.SetAttribute = function(_, name, value)
				writes += 1
				attributes[name] = value
				-- A synchronous fake signal avoids dependence on Studio's signal mode.
				attributeChanged()
			end
			local success, problem = pcall(setProperty, fixture.Instance, "Attributes", desired, fixture.Map)
			expect(success).to.equal(false)
			expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
			expect(fixture.State.Parent).to.equal(private)
			expect(reads).to.equal(1)
			expect(writes).to.equal(1)
			for name, value in atProtection do
				expect(attributes[name]).to.equal(value)
			end
			-- A subsequent write must refuse before even reading the existing attributes.
			expect(setProperty(fixture.Instance, "Attributes", {}, fixture.Map)).to.equal(false)
			expect(reads).to.equal(1)
			expect(writes).to.equal(1)

			-- Ordinary sessions still perform the complete custom update without a guard.
			fixture.Map.forwardSyncPolicy = nil
			expect(setProperty(fixture.Instance, "Attributes", { Ordinary = "allowed" }, fixture.Map)).to.equal(true)
			expect(attributes.Ordinary).to.equal("allowed")
			expect(attributes.Keep).to.equal(nil)
			expect(attributes.Other).to.equal(nil)
		end
	end)

	it("should stop custom attribute writes when the first listener joins an isolated part", function()
		local fixture = physicalFixture("Part")
		local attributes = {}
		local reads, writes = 0, 0
		fixture.State.GetAttributes = function()
			reads += 1
			return table.clone(attributes)
		end
		fixture.State.SetAttribute = function(_, name, value)
			writes += 1
			attributes[name] = value
			-- The first immediate listener joins the part and replaces the map policy.
			fixture.Connected[1] = privateIdentity()
			fixture.Map.forwardSyncPolicy = nil
		end
		local success, problem = pcall(setProperty, fixture.Instance, "Attributes", {
			First = "new",
			Second = "new",
		}, fixture.Map)
		expect(success).to.equal(false)
		expect(
			tostring(problem):find(
				"Joined BasePart writes are unsupported in protected sessions. Assignment was refused.",
				1,
				true
			) ~= nil
		).to.equal(true)
		expect(reads).to.equal(1)
		expect(writes).to.equal(1)
		local count = 0
		for _ in attributes do
			count += 1
		end
		expect(count).to.equal(1)
	end)

	it("should retain the original physical policy and cumulative check budget during revalidation", function()
		local ForwardSyncPolicy = require(script.Parent.Parent.ForwardSyncPolicy)
		local fixture = physicalFixture("Part")
		local original = fixture.Map.forwardSyncPolicy
		local storage = { Name = "ServerStorage", Parent = original.Root }
		local private = { Name = "LocalConfig", Parent = storage }
		original.Services.ServerStorage = { LocalConfig = true }
		local refusal, check, revalidate =
			ForwardSyncPolicy.physicalBoundary(fixture.Map, fixture.Instance, "Attributes", {})
		expect(refusal).to.equal(nil)
		fixture.Map.forwardSyncPolicy = { Root = original.Root, Services = {}, ExcludedRoots = {} }
		fixture.State.Parent = private
		local allowed, problem = pcall(revalidate)
		expect(allowed).to.equal(false)
		expect(tostring(problem):find("protected Studio-only subtree", 1, true) ~= nil).to.equal(true)
		fixture.State.Parent = original.Root
		expect(pcall(revalidate)).to.equal(true)
		-- Exhaust the original counter without sleeping or creating thousands of writes.
		expect(pcall(function()
			for _ = 1, 4096 do
				check()
			end
		end)).to.equal(false)
		local queries = fixture.Queries()
		local withinBudget, budgetProblem = pcall(revalidate)
		expect(withinBudget).to.equal(false)
		expect(tostring(budgetProblem):find("exceeded its synchronous budget", 1, true) ~= nil).to.equal(true)
		expect(fixture.Queries()).to.equal(queries)
	end)

	it("should retain the original physical deadline during revalidation", function()
		local ForwardSyncPolicy = require(script.Parent.Parent.ForwardSyncPolicy)
		local fixture = physicalFixture("Part")
		local refusal, _, revalidate =
			ForwardSyncPolicy.physicalBoundary(fixture.Map, fixture.Instance, "Attributes", {})
		expect(refusal).to.equal(nil)
		task.wait(0.11)
		local success, problem = pcall(revalidate)
		expect(success).to.equal(false)
		expect(tostring(problem):find("exceeded its synchronous budget", 1, true) ~= nil).to.equal(true)
		expect(fixture.Queries()).to.equal(1)
	end)

	it("should guard protected setProperty targets before descriptor or connectivity access", function()
		local private = privateIdentity()
		local fixture = physicalFixture("Part")
		fixture.Map.forwardSyncPolicy.ExcludedRoots[private] = true
		local success = setProperty(private, "CFrame", CFrame.new(), fixture.Map)
		expect(success).to.equal(false)
		expect(fixture.Queries()).to.equal(0)
		expect(fixture.Writes()).to.equal(0)
	end)

	it("should preserve the anchored root when reconciling a stale connected-part CFrame", function()
		const fixture = jointedFixture()
		const original = fixture.Root.CFrame
		const success, problem = pcall(function()
			expect(setProperty(fixture.Torso, "CFrame", CFrame.new(30, 5, 0))).to.equal(true)
			expect(fixture.Root.CFrame).to.equal(original)
			expect(fixture.Torso.CFrame).to.equal(original)
		end)
		fixture.World:Destroy()
		assert(success, problem)
	end)

	it("should retain an explicit root transform on a jointed rig", function()
		const fixture = jointedFixture()
		const desired = CFrame.new(30, 5, 0)
		const success, problem = pcall(function()
			expect(setProperty(fixture.Root, "CFrame", desired)).to.equal(true)
			expect(fixture.Root.CFrame).to.equal(desired)
			expect(fixture.Torso.CFrame).to.equal(desired)
		end)
		fixture.World:Destroy()
		assert(success, problem)
	end)

	it("should move an unjoined part in a WorldRoot", function()
		const world = Instance.new("WorldModel")
		const part = Instance.new("Part")
		part.Anchored = true
		part.Parent = world
		world.Parent = workspace
		const desired = CFrame.new(12, 23, 34)
		const success, problem = pcall(function()
			expect(setProperty(part, "CFrame", desired)).to.equal(true)
			expect(part.CFrame).to.equal(desired)
		end)
		world:Destroy()
		assert(success, problem)
	end)

	it("should allow isolated transforms and leave ordinary joined assignments unchanged", function()
		local part = Instance.new("Part")
		local desired = CFrame.new(12, 23, 34)
		local policy = { Root = part, Services = {}, ExcludedRoots = {} }
		local success = setProperty(part, "CFrame", desired, { forwardSyncPolicy = policy })
		expect(success).to.equal(true)
		expect(part.CFrame).to.equal(desired)
		part:Destroy()
		local fixture = physicalFixture("Part")
		fixture.Map.forwardSyncPolicy = nil
		fixture.Connected[1] = privateIdentity()
		expect(setProperty(fixture.Instance, "CFrame", desired, fixture.Map)).to.equal(true)
		expect(fixture.State.CFrame).to.equal(desired)
		expect(fixture.Writes()).to.equal(1)
		expect(fixture.Queries()).to.equal(0)
		for _, property in { "AssemblyLinearVelocity", "AssemblyAngularVelocity", "Velocity", "RotVelocity" } do
			expect(setProperty(fixture.Instance, property, Vector3.new(1, 2, 3), fixture.Map)).to.equal(true)
		end
		expect(fixture.Queries()).to.equal(0)
		table.clear(fixture.Connected)
		fixture.Map.forwardSyncPolicy = { Root = fixture.State.Parent, Services = {}, ExcludedRoots = {} }
		expect(setProperty(fixture.Instance, "AssemblyLinearVelocity", Vector3.new(3, 2, 1), fixture.Map)).to.equal(
			true
		)
		expect(fixture.Queries()).to.equal(1)
	end)

	it("should refuse recursive Model scaling only in protected sessions", function()
		local model = Instance.new("Model")
		local sentinel = Instance.new("Part")
		sentinel.Parent = model
		local size = sentinel.Size
		local map = { forwardSyncPolicy = { Root = model, Services = {}, ExcludedRoots = { [sentinel] = true } } }
		local success, problem = setProperty(model, "Scale", 2, map)
		expect(success).to.equal(false)
		expect(problem.details.message:find("Recursive Model scaling", 1, true) ~= nil).to.equal(true)
		expect(model:GetScale()).to.equal(1)
		expect(sentinel.Size).to.equal(size)
		map.forwardSyncPolicy = nil
		expect(setProperty(model, "Scale", 2, map)).to.equal(true)
		expect(model:GetScale()).to.equal(2)
		expect(sentinel.Size).to.equal(size * 2)
		model:Destroy()
	end)

	it("should refuse joint writes with unknown or protected current endpoints before endpoint access", function()
		for _, className in { "Motor6D", "WeldConstraint" } do
			local fixture = physicalFixture(className)
			local private = privateIdentity()
			fixture.State.Part1 = private
			local properties = if className == "Motor6D"
				then { "C0", "C1", "Transform", "Part0", "Part1", "part1", "Enabled" }
				else { "Part0", "Part1", "Part0Internal", "Part1Internal", "Enabled" }
			for _, mapped in { false, true } do
				if mapped then
					fixture.Map.fromInstances[private] = "STALE"
					fixture.Map.forwardSyncPolicy.ExcludedRoots[private] = true
				end
				for _, property in properties do
					expect(setProperty(fixture.Instance, property, nil, fixture.Map)).to.equal(false)
				end
			end
			expect(fixture.Writes()).to.equal(0)
			expect(fixture.Queries()).to.equal(0)
		end
	end)

	it("should guard Motor scalar joint writes after an endpoint stops being managed-public", function()
		local motor = physicalFixture("Motor")
		local endpoint = physicalFixture("Part")
		local private = privateIdentity()
		motor.State.Part0 = endpoint.Instance
		motor.Map.fromInstances[endpoint.Instance] = "ENDPOINT"
		for _, property in { "DesiredAngle", "MaxVelocity" } do
			expect(setProperty(motor.Instance, property, 0.5, motor.Map)).to.equal(true)
			expect(motor.State[property]).to.equal(0.5)
		end
		motor.State.Part1 = private
		for _, property in { "DesiredAngle", "MaxVelocity" } do
			local success, problem = setProperty(motor.Instance, property, 1, motor.Map)
			expect(success).to.equal(false)
			expect(problem.details.message:find("endpoint is not known managed-public", 1, true) ~= nil).to.equal(true)
		end
		motor.Map.fromInstances[private] = "STALE"
		motor.Map.forwardSyncPolicy.ExcludedRoots[private] = true
		for _, property in { "DesiredAngle", "MaxVelocity" } do
			expect(setProperty(motor.Instance, property, 1, motor.Map)).to.equal(false)
			expect(motor.State[property]).to.equal(0.5)
		end
		expect(motor.Writes()).to.equal(2)
		expect(endpoint.Queries()).to.equal(2)
		motor.Map.forwardSyncPolicy = nil
		for _, property in { "DesiredAngle", "MaxVelocity" } do
			expect(setProperty(motor.Instance, property, 1, motor.Map)).to.equal(true)
			expect(motor.State[property]).to.equal(1)
		end
		expect(motor.Writes()).to.equal(4)
		expect(endpoint.Queries()).to.equal(2)
	end)

	it("should refuse unsupported Constraint and Attachment scalar writes only in protected sessions", function()
		for _, case in
			{
				{ ClassName = "HingeConstraint", Property = "Enabled", Value = false },
				{ ClassName = "Attachment", Property = "CFrame", Value = CFrame.new(1, 2, 3) },
			}
		do
			local instance = Instance.new(case.ClassName)
			local previous = instance[case.Property]
			local map = {
				fromInstances = { [instance] = "PUBLIC" },
				forwardSyncPolicy = { Root = instance, Services = {}, ExcludedRoots = {} },
			}
			local success, problem = setProperty(instance, case.Property, case.Value, map)
			expect(success).to.equal(false)
			expect(problem.details.message:find("physical scalar assignment boundary is unsupported", 1, true) ~= nil).to.equal(
				true
			)
			expect(instance[case.Property]).to.equal(previous)
			map.forwardSyncPolicy = nil
			expect(setProperty(instance, case.Property, case.Value, map)).to.equal(true)
			expect(instance[case.Property]).to.equal(case.Value)
			instance:Destroy()
		end
	end)

	it("should check desired joint endpoints and connected identities before assignment", function()
		local joint = physicalFixture("WeldConstraint")
		local endpoint = physicalFixture("Part")
		local private = privateIdentity()
		joint.State.Part0 = endpoint.Instance
		joint.Map.fromInstances[endpoint.Instance] = "ENDPOINT"
		for _, property in { "Part0", "Part1Internal" } do
			expect(setProperty(joint.Instance, property, private, joint.Map)).to.equal(false)
		end
		expect(endpoint.Queries()).to.equal(0)
		endpoint.Connected[1] = private
		expect(setProperty(joint.Instance, "Enabled", true, joint.Map)).to.equal(false)
		joint.Map.fromInstances[private] = "STALE"
		joint.Map.forwardSyncPolicy.ExcludedRoots[private] = true
		expect(setProperty(joint.Instance, "Enabled", true, joint.Map)).to.equal(false)
		expect(joint.Writes()).to.equal(0)
		local public = physicalFixture("Part")
		endpoint.Connected[1] = public.Instance
		joint.Map.fromInstances[public.Instance] = "OTHER_PUBLIC"
		expect(setProperty(joint.Instance, "Enabled", true, joint.Map)).to.equal(true)
		expect(joint.State.Enabled).to.equal(true)
		expect(joint.Writes()).to.equal(1)
	end)

	it("should refuse unsupported and oversized physical connectivity without assignment", function()
		local fixture = physicalFixture("Part")
		-- A plain replacement retains actual descriptor assignment but lacks the API.
		local unsupported = { ClassName = "Part", IsA = fixture.Instance.IsA }
		expect(setProperty(unsupported, "CFrame", CFrame.new(), fixture.Map)).to.equal(false)
		expect(unsupported.CFrame).to.equal(nil)
		local joint = physicalFixture("Weld")
		joint.State.Part0 = fixture.Instance
		joint.Map.fromInstances[fixture.Instance] = "ENDPOINT"
		for index = 1, 257 do
			fixture.Connected[index] = privateIdentity()
		end
		expect(setProperty(joint.Instance, "C0", CFrame.new(), joint.Map)).to.equal(false)
		expect(joint.Writes()).to.equal(0)
	end)

	it("should guard actual direct and container joint Parent assignments before endpoint payload access", function()
		for _, className in { "Weld", "WeldConstraint" } do
			local joint = physicalFixture(className)
			local container = physicalFixture("Folder")
			local private = privateIdentity()
			joint.State.Part1 = private
			container.Children[1] = joint.Instance
			local map = InstanceMap.new()
			map.__connectSignals = function() end
			map:insert("JOINT", joint.Instance)
			map:insert("CONTAINER", container.Instance)
			map.forwardSyncPolicy = container.Map.forwardSyncPolicy
			local destination = container.State.Parent
			for _, mapped in { false, true } do
				if mapped then
					map.fromInstances[private] = "STALE_PRIVATE"
					map.forwardSyncPolicy.ExcludedRoots[private] = true
				end
				for _, candidate in { joint.Instance, container.Instance } do
					local previous = candidate.Parent
					local success, problem = map:applyStructuralProperty(candidate, "Parent", destination)
					expect(success).to.equal(false)
					expect(tostring(problem):find("endpoint is not known managed-public", 1, true) ~= nil).to.equal(
						true
					)
					expect(candidate.Parent).to.equal(previous)
					expect(map.observedParents[candidate]).to.equal(previous)
					expect(map.knownParents[candidate]).to.equal(previous)
					expect(map.structuralAssignments[candidate]).to.equal(nil)
					-- Raw retained-child and detach routes use this same actual assignment.
					expect(pcall(map.__assignStructuralProperty, map, candidate, "Parent", nil)).to.equal(false)
				end
			end
			local endpoint = physicalFixture("Part")
			joint.State.Part1 = endpoint.Instance
			map.fromInstances[endpoint.Instance] = "PUBLIC_ENDPOINT"
			expect(map:applyStructuralProperty(container.Instance, "Parent", destination)).to.equal(true)
			expect(map:applyStructuralProperty(joint.Instance, "Parent", destination)).to.equal(true)
			-- Ordinary sessions retain the original behavior even with unknown endpoints.
			joint.State.Part1 = private
			map.forwardSyncPolicy = nil
			expect(map:applyStructuralProperty(container.Instance, "Parent", destination)).to.equal(true)
			expect(map:applyStructuralProperty(joint.Instance, "Parent", destination)).to.equal(true)
			expect(joint.Writes()).to.equal(2)
			expect(container.Writes()).to.equal(2)
		end
	end)

	it("should refuse unknown joint components and protected descendants before structural traversal", function()
		local container = physicalFixture("Folder")
		local joint = physicalFixture("WeldConstraint")
		local part = physicalFixture("Part")
		local private = privateIdentity()
		joint.State.Part0 = part.Instance
		part.Connected[1] = private
		container.Children[1] = joint.Instance
		local map = InstanceMap.new()
		map.fromInstances[part.Instance] = "ENDPOINT"
		map.forwardSyncPolicy = container.Map.forwardSyncPolicy
		local success, problem = pcall(map.__assignStructuralProperty, map, container.Instance, "Parent", nil)
		expect(success).to.equal(false)
		expect(tostring(problem):find("component is not known managed-public", 1, true) ~= nil).to.equal(true)
		container.Children[1] = private
		map.forwardSyncPolicy.ExcludedRoots[private] = true
		expect(pcall(map.__assignStructuralProperty, map, container.Instance, "Parent", nil)).to.equal(false)
		expect(container.Writes()).to.equal(0)
		-- Refuse the oversized native result without walking even one child payload.
		table.clear(map.forwardSyncPolicy.ExcludedRoots)
		for index = 1, 257 do
			container.Children[index] = private
		end
		local bounded, reason = pcall(map.__assignStructuralProperty, map, container.Instance, "Parent", nil)
		expect(bounded).to.equal(false)
		expect(tostring(reason):find("member limit", 1, true) ~= nil).to.equal(true)
		expect(container.Writes()).to.equal(0)
	end)

	it(
		"should refuse existing part simulation-container activation and detachment despite empty connectivity",
		function()
			local part = physicalFixture("Part")
			local container = physicalFixture("Folder")
			container.Children[1] = part.Instance
			local world = {
				IsA = function(_, class)
					return class == "WorldRoot"
				end,
			}
			local map = InstanceMap.new()
			map.__connectSignals = function() end
			map:insert("PART", part.Instance)
			map:insert("CONTAINER", container.Instance)
			map.forwardSyncPolicy = container.Map.forwardSyncPolicy
			for _, candidate in { part.Instance, container.Instance } do
				local success, problem = map:applyStructuralProperty(candidate, "Parent", world)
				expect(success).to.equal(false)
				expect(tostring(problem):find("latent incoming links cannot be verified", 1, true) ~= nil).to.equal(
					true
				)
			end
			expect(part.Queries()).to.equal(0)
			-- Moving within the SAME simulation container is not an activation proof shortcut.
			-- It still performs the ordinary component check, and refuses joined parts.
			expect(map:applyStructuralProperty(part.Instance, "Parent", container.Instance)).to.equal(true)
			part.State.Parent = world
			expect(map:applyStructuralProperty(part.Instance, "Parent", nil)).to.equal(false)
			expect(pcall(map.destroyInstance, map, part.Instance)).to.equal(false)
			expect(part.State.Parent).to.equal(world)
			map.forwardSyncPolicy = nil
			expect(map:applyStructuralProperty(part.Instance, "Parent", nil)).to.equal(true)
		end
	)

	it("should publish fresh owned parts immediately without extending proof to later moves", function()
		local world = Instance.new("WorldModel")
		local other = Instance.new("WorldModel")
		local root = Instance.new("Folder")
		world.Parent = root
		other.Parent = root
		local map = InstanceMap.new()
		map.forwardSyncPolicy = { Root = root, Services = {}, ExcludedRoots = {} }
		local virtual = {
			ROOT = { ClassName = "Folder", Name = "FreshTree", Properties = {}, Children = { "PART" } },
			PART = { ClassName = "Part", Name = "Fresh", Properties = {}, Children = {} },
		}
		local unapplied = reifyInstance({}, map, virtual, "ROOT", world, function() end)
		local part = map.fromIds.PART
		expect(part ~= nil).to.equal(true)
		expect(map.fromIds.ROOT.Parent).to.equal(world)
		expect(part.Parent).to.equal(map.fromIds.ROOT)
		expect(next(unapplied.updated)).to.equal(nil)
		local moved, problem = map:applyStructuralProperty(part, "Parent", other)
		expect(moved).to.equal(false)
		expect(tostring(problem):find("latent incoming links", 1, true) ~= nil).to.equal(true)
		expect(part.Parent).to.equal(map.fromIds.ROOT)
		map:stop()
		root:Destroy()
	end)

	it("should refuse late physical publication without destroying an exposed detached part during cleanup", function()
		local root = Instance.new("Folder")
		local world = Instance.new("WorldModel")
		world.Parent = root
		local map = InstanceMap.new()
		map.forwardSyncPolicy = { Root = root, Services = {}, ExcludedRoots = {} }
		local detached
		map.__assignStructuralProperty = function(self, instance, property, value)
			if property == "Name" then
				detached = instance
			end
			InstanceMap.__assignStructuralProperty(self, instance, property, value)
		end
		local success, problem = pcall(reifyInstance, {}, map, {
			PART = { ClassName = "Part", Name = "Late", Properties = {}, Children = {} },
		}, "PART", world)
		expect(success).to.equal(false)
		expect(tostring(problem):find("latent incoming links", 1, true) ~= nil).to.equal(true)
		expect(detached ~= nil).to.equal(true)
		expect(detached.Parent).to.equal(nil)
		expect(map:size()).to.equal(0)
		-- Cleanup cannot prove the absence of incoming private links after exposure.
		-- Destroy would clear those references, so the original refusal must survive.
		expect(pcall(function()
			detached.Parent = root
		end)).to.equal(true)
		map:stop()
		root:Destroy()
	end)

	it("should preserve protected joint endpoints during deferred reference assignments", function()
		local root = Instance.new("Folder")
		local protected = Instance.new("Folder")
		protected.Parent = root
		local sentinel = Instance.new("Part")
		sentinel.Parent = protected
		local target = Instance.new("Part")
		target.Parent = root
		local weld = Instance.new("WeldConstraint")
		weld.Part1 = sentinel
		weld.Parent = root
		local instanceMap = InstanceMap.new()
		instanceMap:insert("WELD", weld)
		instanceMap:insert("TARGET", target)
		instanceMap.forwardSyncPolicy = { Root = root, Services = {}, ExcludedRoots = { [protected] = true } }
		for _, ref in { "TARGET", "00000000000000000000000000000000" } do
			local unapplied = PatchSet.newEmpty()
			applyDeferredRefs(instanceMap, {
				{ id = "WELD", instance = weld, propertyName = "Part1", virtualValue = { Ref = ref } },
			}, unapplied)
			expect(weld.Part1).to.equal(sentinel)
			expect(#unapplied.updated).to.equal(1)
			expect(unapplied.updated[1].changedProperties.Part1.Ref).to.equal(ref)
		end
		instanceMap:stop()
		root:Destroy()
	end)

	local function isEmpty(table)
		return next(table) == nil, "Table was not empty"
	end

	local function size(dict)
		local len = 0

		for _ in dict do
			len = len + 1
		end

		return len
	end

	it("should authorize only resolved references immediately before assignment, including nil", function()
		local reference = Instance.new("ObjectValue")
		local target = Instance.new("Folder")
		local instanceMap = InstanceMap.new()
		instanceMap:insert("REFERENCE", reference)
		instanceMap:insert("TARGET", target)
		local unapplied = PatchSet.newEmpty()
		local assignments, finished, steps = 0, 0, 0
		applyDeferredRefs(
			instanceMap,
			{
				{ id = "REFERENCE", instance = reference, propertyName = "Value", virtualValue = { Ref = "MISSING" } },
				{ id = "REFERENCE", instance = reference, propertyName = "Value", virtualValue = { Ref = "TARGET" } },
				{
					id = "REFERENCE",
					instance = reference,
					propertyName = "Value",
					virtualValue = { Ref = "00000000000000000000000000000000" },
				},
				{
					id = "REFERENCE",
					instance = reference,
					propertyName = "ClassName",
					virtualValue = { Ref = "REFERENCE" },
				},
			},
			unapplied,
			function()
				steps += 1
			end,
			function(instance, property, value)
				expect(finished).to.equal(assignments)
				assignments += 1
				expect(instance).to.equal(reference)
				if property == "Value" then
					expect(reference.Value).to.equal(if assignments == 1 then nil else target)
					expect(value).to.equal(if assignments == 1 then target else nil)
				else
					expect(property).to.equal("ClassName")
					expect(value).to.equal(reference)
				end
				return function(success)
					finished += 1
					expect(success).to.equal(property == "Value")
					expect(reference[property]).to.equal(if success then value else "ObjectValue")
				end
			end
		)
		expect(assignments).to.equal(3)
		expect(finished).to.equal(assignments)
		expect(steps >= 3).to.equal(true)
		expect(reference.Value).to.equal(nil)
		expect(#unapplied.updated).to.equal(1)
		expect(unapplied.updated[1].changedProperties.Value.Ref).to.equal("MISSING")
		instanceMap:stop()
		reference:Destroy()
		target:Destroy()
	end)

	it("should retain only mapped, parented additions when cooperative construction is cancelled", function()
		local parent = Instance.new("Folder")
		local instanceMap = InstanceMap.new()
		local cancelled = {}
		local virtualInstances = {
			ROOT = {
				ClassName = "Folder",
				Name = "Root",
				Properties = {},
				Children = { "FIRST", "SECOND" },
			},
			FIRST = { ClassName = "Folder", Name = "First", Properties = {}, Children = {} },
			SECOND = { ClassName = "Folder", Name = "Second", Properties = {}, Children = {} },
		}
		local success, problem = pcall(reifyInstance, {}, instanceMap, virtualInstances, "ROOT", parent, function()
			if instanceMap.fromIds.FIRST then
				error(cancelled, 0)
			end
		end)
		expect(success).to.equal(false)
		expect(problem).to.equal(cancelled)
		expect(instanceMap.fromIds.ROOT.Parent).to.equal(parent)
		expect(instanceMap.fromIds.FIRST.Parent).to.equal(instanceMap.fromIds.ROOT)
		expect(instanceMap.fromIds.SECOND).to.equal(nil)
		expect(#parent:GetChildren()).to.equal(1)
		expect(#instanceMap.fromIds.ROOT:GetChildren()).to.equal(1)
		for id, instance in instanceMap.fromIds do
			expect(instanceMap.fromInstances[instance]).to.equal(id)
		end
		instanceMap:stop()
		parent:Destroy()
	end)

	it("should preserve child order and deferred references across cooperative yields", function()
		local parent = Instance.new("Folder")
		local instanceMap = InstanceMap.new()
		local deferredRefs = {}
		local virtualInstances = {
			ROOT = {
				ClassName = "Folder",
				Name = "Root",
				Properties = {},
				Children = { "FIRST", "SECOND", "THIRD" },
			},
			FIRST = { ClassName = "Folder", Name = "Same", Properties = {}, Children = {} },
			SECOND = {
				ClassName = "ObjectValue",
				Name = "Same",
				Properties = { Value = { Ref = "THIRD" } },
				Children = {},
			},
			THIRD = { ClassName = "Folder", Name = "Same", Properties = {}, Children = {} },
		}
		local worker = coroutine.create(function()
			local unapplied = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT", parent, function()
				coroutine.yield()
			end)
			applyDeferredRefs(instanceMap, deferredRefs, unapplied, function()
				coroutine.yield()
			end)
			return unapplied
		end)
		local yields = 0
		local unapplied
		repeat
			local success, result = coroutine.resume(worker)
			assert(success, result)
			unapplied = result
			yields += 1
		until coroutine.status(worker) == "dead"
		expect(yields > 4).to.equal(true)
		expect(PatchSet.isEmpty(unapplied)).to.equal(true)
		local children = instanceMap.fromIds.ROOT:GetChildren()
		expect(children[1]).to.equal(instanceMap.fromIds.FIRST)
		expect(children[2]).to.equal(instanceMap.fromIds.SECOND)
		expect(children[3]).to.equal(instanceMap.fromIds.THIRD)
		expect(instanceMap.fromIds.SECOND.Value).to.equal(instanceMap.fromIds.THIRD)
		instanceMap:stop()
		parent:Destroy()
	end)

	it("should budget deep hierarchy construction without recursive call growth", function()
		local virtualInstances = {}
		for index = 1, 96 do
			virtualInstances[tostring(index)] = {
				ClassName = "Folder",
				Name = tostring(index),
				Properties = {},
				Children = if index == 96 then {} else { tostring(index + 1) },
			}
		end
		local parent = Instance.new("Folder")
		local instanceMap = InstanceMap.new()
		local steps = 0
		local unapplied = reifyInstance({}, instanceMap, virtualInstances, "1", parent, function()
			steps += 1
		end)
		expect(PatchSet.isEmpty(unapplied)).to.equal(true)
		expect(instanceMap:size()).to.equal(96)
		expect(steps > 96).to.equal(true)
		for index = 1, 96 do
			local expectedParent = if index == 1 then parent else instanceMap.fromIds[tostring(index - 1)]
			expect(instanceMap.fromIds[tostring(index)].Parent).to.equal(expectedParent)
		end
		instanceMap:stop()
		parent:Destroy()
	end)

	it("should revalidate noncooperative publication after yielding work and discard detached objects", function()
		local root = Instance.new("Folder")
		local storage = Instance.new("Folder")
		storage.Name = "PublicStorage"
		storage.Parent = root
		local instanceMap = InstanceMap.new()
		instanceMap.forwardSyncPolicy = {
			Root = root,
			Services = { ServerStorage = { Private = true } },
			ExcludedRoots = {},
		}
		local detached
		local child
		local insert = instanceMap.insert
		instanceMap.insert = function(self, id, instance)
			insert(self, id, instance)
			if id == "CHILD" then
				child = instance
				detached = instance.Parent
				coroutine.yield()
			end
		end
		local virtualInstances = {
			ROOT = {
				ClassName = "Folder",
				Name = "Private",
				Properties = {},
				Children = { "CHILD" },
			},
			CHILD = { ClassName = "Folder", Name = "Child", Properties = {}, Children = {} },
		}
		local worker = coroutine.create(function()
			return reifyInstance({}, instanceMap, virtualInstances, "ROOT", storage)
		end)
		local started, startProblem = coroutine.resume(worker)
		assert(started, startProblem)
		expect(coroutine.status(worker)).to.equal("suspended")
		storage.Name = "ServerStorage"
		local success, problem = coroutine.resume(worker)
		expect(success).to.equal(false)
		expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
		expect(#storage:GetChildren()).to.equal(0)
		expect(instanceMap:size()).to.equal(0)
		expect(detached ~= nil).to.equal(true)
		expect(instanceMap.instancesToSignal[child]).to.equal(nil)
		expect(instanceMap.fromInstances[child]).to.equal(nil)
		-- Destroy locks Parent. Refusal must not leave an unparented ghost subtree.
		expect(pcall(function()
			detached.Parent = storage
		end)).to.equal(false)
		expect(next(instanceMap.forwardSyncPolicy.ExcludedRoots)).to.equal(nil)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should guard unmapped Source reads through detached intended ancestors", function()
		local Source = require(script.Parent.setSource)
		local ForwardSyncPolicy = require(script.Parent.Parent.ForwardSyncPolicy)
		local parent = Instance.new("Folder")
		local private = Instance.new("Folder")
		private.Parent = parent
		local ancestor = Instance.new("Folder")
		ancestor.Parent = parent
		local policy = { Root = parent, Services = {}, ExcludedRoots = { [private] = true } }
		local reads, mutations = 0, 0
		local detached
		local setter = Source({
			ConnectChanged = function()
				return { Disconnect = function() end }
			end,
			GetEditorSource = function(instance)
				assert(not ForwardSyncPolicy.excludesInstance(policy, instance), "Protected Source must not be read.")
				reads += 1
				detached = instance
				-- Yield from an ordinary helper, never an Instance/table metamethod.
				coroutine.yield()
				return ""
			end,
			Spawn = function(callback)
				callback()
			end,
			UpdateSourceAsync = function()
				mutations += 1
			end,
		})
		local map = InstanceMap.new(nil, nil, setter)
		map.forwardSyncPolicy = policy
		local virtualInstances = {
			ROOT = { ClassName = "Folder", Name = "Public", Properties = {}, Children = { "SCRIPT" } },
			SCRIPT = {
				ClassName = "ModuleScript",
				Name = "Script",
				Properties = { Source = { String = "forbidden" } },
				Children = {},
			},
		}
		local worker = coroutine.create(function()
			return reifyInstance({}, map, virtualInstances, "ROOT", ancestor)
		end)
		local started, problem = coroutine.resume(worker)
		assert(started, problem)
		expect(coroutine.status(worker)).to.equal("suspended")
		expect(map:size()).to.equal(0)
		-- The publication ancestor moves while all new objects are still unmapped.
		ancestor.Parent = private
		local success, err = coroutine.resume(worker)
		expect(success).to.equal(false)
		expect(tostring(err):find("protected", 1, true) ~= nil).to.equal(true)
		expect(reads).to.equal(1)
		expect(mutations).to.equal(0)
		expect(map:size()).to.equal(0)
		expect(pcall(function()
			detached.Parent = ancestor
		end)).to.equal(false)
		map:stop()
		parent:Destroy()
	end)

	it("should report synchronously cancelled unmapped Source assignments as unapplied", function()
		local Source = require(script.Parent.setSource)
		local setter = Source({
			ConnectChanged = function()
				return { Disconnect = function() end }
			end,
			GetEditorSource = function()
				return ""
			end,
			Spawn = function(callback)
				callback()
			end,
			UpdateSourceAsync = function()
				-- An invocation can return without accepting any proposal.
			end,
		})
		local map = InstanceMap.new(nil, nil, setter)
		local virtualInstances = {
			ROOT = {
				ClassName = "ModuleScript",
				Name = "Script",
				Properties = { Source = { String = "unapplied" } },
				Children = {},
			},
		}
		local unapplied = reifyInstance({}, map, virtualInstances, "ROOT")
		expect(#unapplied.updated).to.equal(1)
		expect(unapplied.updated[1].changedProperties.Source.String).to.equal("unapplied")
		local instance = map.fromIds.ROOT
		expect(instance ~= nil).to.equal(true)
		map:stop()
		instance:Destroy()
	end)

	it("should retain reification Source guards after mapping queued operations", function()
		local Source = require(script.Parent.setSource)
		local parent = Instance.new("Folder")
		local private = Instance.new("Folder")
		private.Parent = parent
		local ancestor = Instance.new("Folder")
		ancestor.Parent = parent
		local ready = {}
		local reads, mutations = 0, 0
		local setter = Source({
			ConnectChanged = function()
				return { Disconnect = function() end }
			end,
			GetEditorSource = function()
				reads += 1
				return ""
			end,
			Spawn = function(callback)
				table.insert(ready, callback)
			end,
			UpdateSourceAsync = function()
				mutations += 1
			end,
		})
		local map = InstanceMap.new(nil, nil, setter)
		map.forwardSyncPolicy = { Root = parent, Services = {}, ExcludedRoots = { [private] = true } }
		local outcome
		map.onSourceOutcome = function(_, operation)
			outcome = operation
		end
		local virtualInstances = {
			ROOT = {
				ClassName = "ModuleScript",
				Name = "Script",
				Properties = { Source = { String = "forbidden" } },
				Children = {},
			},
		}
		local unapplied = reifyInstance({}, map, virtualInstances, "ROOT", ancestor)
		expect(PatchSet.isEmpty(unapplied)).to.equal(true)
		expect(map:size()).to.equal(1)
		ancestor.Parent = private
		for _, callback in ready do
			callback()
		end
		expect(reads).to.equal(1)
		expect(mutations).to.equal(0)
		expect(outcome.Status).to.equal("locally-cancelled")
		expect(outcome.CommitUncertain).to.equal(false)
		map:stop()
		parent:Destroy()
	end)

	it("should refuse reify scalar assignment after its published target becomes protected", function()
		local parent = Instance.new("Folder")
		local private = Instance.new("Folder")
		private.Parent = parent
		local instanceMap = InstanceMap.new()
		instanceMap.forwardSyncPolicy = { Root = parent, Services = {}, ExcludedRoots = { [private] = true } }
		local virtualInstances = {
			ROOT = {
				ClassName = "StringValue",
				Name = "Public",
				Properties = { Value = { String = "Forbidden" } },
				Children = {},
			},
		}
		local steps = 0
		local success, problem = pcall(reifyInstance, {}, instanceMap, virtualInstances, "ROOT", parent, function()
			steps += 1
			if steps == 3 then
				instanceMap.fromIds.ROOT.Parent = private
			end
		end)
		expect(success).to.equal(false)
		expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
		expect(steps).to.equal(3)
		-- The earlier public publication stays mapped under the partial-work contract.
		expect(instanceMap.fromIds.ROOT.Parent).to.equal(private)
		expect(instanceMap.fromIds.ROOT.Value).to.equal("")
		instanceMap:stop()
		parent:Destroy()
	end)

	it("should refuse deferred references moved into protected subtrees before property access", function()
		for _, moved in { "recipient", "referent" } do
			local root = {}
			local private = { Name = "Private", Parent = root }
			local accesses = 0
			local recipient = setmetatable({ Name = "Public", Parent = root }, {
				__index = function(_, key)
					accesses += 1
					error(`A refused reference must not expose "{tostring(key)}".`, 0)
				end,
				__newindex = function(_, key)
					accesses += 1
					error(`A refused reference must not assign "{tostring(key)}".`, 0)
				end,
			})
			local referent = { Name = "Other", Parent = root }
			local instanceMap = {
				fromIds = { OTHER = referent },
				forwardSyncPolicy = { Root = root, Services = {}, ExcludedRoots = { [private] = true } },
				pauseInstance = function() end,
			}
			local references = {
				{ id = "PUBLIC", instance = recipient, propertyName = "Value", virtualValue = { Ref = "OTHER" } },
			}
			local success, problem = pcall(applyDeferredRefs, instanceMap, references, PatchSet.newEmpty(), function()
				if moved == "recipient" then
					recipient.Parent = private
				else
					referent.Parent = private
				end
			end)
			expect(success).to.equal(false)
			expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
			expect(accesses).to.equal(0)
		end
	end)

	it("should stop before later deferred references after cancellation", function()
		local parent = Instance.new("Folder")
		local first = Instance.new("ObjectValue")
		local second = Instance.new("ObjectValue")
		first.Parent = parent
		second.Parent = parent
		local instanceMap = InstanceMap.new()
		instanceMap:insert("TARGET", parent)
		local cancelled = {}
		local references = {
			{ id = "FIRST", instance = first, propertyName = "Value", virtualValue = { Ref = "TARGET" } },
			{ id = "SECOND", instance = second, propertyName = "Value", virtualValue = { Ref = "TARGET" } },
		}
		local success, problem = pcall(applyDeferredRefs, instanceMap, references, PatchSet.newEmpty(), function()
			if first.Value == parent then
				error(cancelled, 0)
			end
		end)
		expect(success).to.equal(false)
		expect(problem).to.equal(cancelled)
		expect(first.Value).to.equal(parent)
		expect(second.Value).to.equal(nil)
		instanceMap:stop()
		parent:Destroy()
	end)

	it("should throw when given a bogus ID", function()
		expect(function()
			local deferredRefs = {}
			local instanceMap = InstanceMap.new()
			local unappliedPatch = reifyInstance(deferredRefs, instanceMap, {}, "Hi, mom!", game)

			applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)
		end).to.throw()
	end)

	it("should return an error when given bogus class names", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "Balogna",
				Name = "Food",
				Properties = {},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT", nil)

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		assert(instanceMap:size() == 0, "expected instanceMap to be empty")

		expect(size(unappliedPatch.added)).to.equal(1)
		expect(unappliedPatch.added["ROOT"]).to.equal(virtualInstances["ROOT"])

		assert(isEmpty(unappliedPatch.removed), "expected no removes")
		assert(isEmpty(unappliedPatch.updated), "expected no updates")
	end)

	it("should assign name and properties", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "StringValue",
				Name = "Spaghetti",
				Properties = {
					Value = {
						String = "Hello, world!",
					},
				},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		assert(PatchSet.isEmpty(unappliedPatch), "expected remaining patch to be empty")

		local instance = instanceMap.fromIds["ROOT"]
		expect(instance.ClassName).to.equal("StringValue")
		expect(instance.Name).to.equal("Spaghetti")
		expect(instance.Value).to.equal("Hello, world!")

		expect(instanceMap:size()).to.equal(1)
	end)

	it("should construct children", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "Folder",
				Name = "Parent",
				Properties = {},
				Children = { "CHILD" },
			},

			CHILD = {
				ClassName = "Folder",
				Name = "Child",
				Properties = {},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		assert(PatchSet.isEmpty(unappliedPatch), "expected remaining patch to be empty")

		local instance = instanceMap.fromIds["ROOT"]
		expect(instance.ClassName).to.equal("Folder")
		expect(instance.Name).to.equal("Parent")

		local child = instance.Child
		expect(child.ClassName).to.equal("Folder")

		expect(instanceMap:size()).to.equal(2)
	end)

	it("should still construct parents if children fail", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "Folder",
				Name = "Parent",
				Properties = {},
				Children = { "CHILD" },
			},

			CHILD = {
				ClassName = "this ain't an Instance",
				Name = "Child",
				Properties = {},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		expect(size(unappliedPatch.added)).to.equal(1)
		expect(unappliedPatch.added["CHILD"]).to.equal(virtualInstances["CHILD"])
		assert(isEmpty(unappliedPatch.updated), "expected no updates")
		assert(isEmpty(unappliedPatch.removed), "expected no removes")

		local instance = instanceMap.fromIds["ROOT"]
		expect(instance.ClassName).to.equal("Folder")
		expect(instance.Name).to.equal("Parent")

		expect(#instance:GetChildren()).to.equal(0)
		expect(instanceMap:size()).to.equal(1)
	end)

	it("should fail gracefully when setting erroneous properties", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "StringValue",
				Name = "Root",
				Properties = {
					Value = {
						Type = "Vector3",
						Value = { 1, 2, 3 },
					},
				},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		local instance = instanceMap.fromIds["ROOT"]
		expect(instance.ClassName).to.equal("StringValue")
		expect(instance.Name).to.equal("Root")

		assert(isEmpty(unappliedPatch.added), "expected no additions")
		expect(#unappliedPatch.updated).to.equal(1)
		assert(isEmpty(unappliedPatch.removed), "expected no removes")

		local update = unappliedPatch.updated[1]
		expect(update.id).to.equal("ROOT")
		expect(size(update.changedProperties)).to.equal(1)

		local property = update.changedProperties["Value"]
		expect(property).to.equal(virtualInstances["ROOT"].Properties.Value)
	end)

	-- This is the simplest ref case: ensure that setting a ref property that
	-- points to an instance that was previously created as part of the same
	-- reify operation works.
	it("should apply properties containing refs to ancestors", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "Folder",
				Name = "Root",
				Properties = {},
				Children = { "CHILD" },
			},

			CHILD = {
				ClassName = "ObjectValue",
				Name = "Child",
				Properties = {
					Value = {
						Ref = "ROOT",
					},
				},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		assert(PatchSet.isEmpty(unappliedPatch), "expected remaining patch to be empty")

		local root = instanceMap.fromIds["ROOT"]
		local child = instanceMap.fromIds["CHILD"]
		expect(child.Value).to.equal(root)
	end)

	-- This is another simple case: apply a ref property that points to an
	-- existing instance. In this test, that instance was created before the
	-- reify operation started and is present in instanceMap.
	it("should apply properties containing refs to previously-existing instances", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "ObjectValue",
				Name = "Root",
				Properties = {
					Value = {
						Ref = "EXISTING",
					},
				},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()

		local existing = Instance.new("Folder")
		existing.Name = "Existing"
		instanceMap:insert("EXISTING", existing)

		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		assert(PatchSet.isEmpty(unappliedPatch), "expected remaining patch to be empty")

		local root = instanceMap.fromIds["ROOT"]
		expect(root.Value).to.equal(existing)
	end)

	-- This is a tricky ref case: CHILD_A points to CHILD_B, but is constructed
	-- first. Deferred ref application is required to implement this case
	-- correctly.
	it("should apply properties containing refs to later siblings correctly", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "Folder",
				Name = "Root",
				Properties = {},
				Children = { "CHILD_A", "CHILD_B" },
			},

			CHILD_A = {
				ClassName = "ObjectValue",
				Name = "Child A",
				Properties = {
					Value = {
						Ref = "CHILD_B",
					},
				},
				Children = {},
			},

			CHILD_B = {
				ClassName = "Folder",
				Name = "Child B",
				Properties = {},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		assert(PatchSet.isEmpty(unappliedPatch), "expected remaining patch to be empty")

		local childA = instanceMap.fromIds["CHILD_A"]
		local childB = instanceMap.fromIds["CHILD_B"]
		expect(childA.Value).to.equal(childB)
	end)

	-- This is the classic case that calls for deferred ref application. In this
	-- test, the root instance has a ref property that refers to its child. The
	-- root is definitely constructed first.
	--
	-- This is distinct from the sibling case in that the child will be
	-- constructed as part of a recursive call before the parent has totally
	-- finished. Given deferred refs, this should not fail, but it is a good
	-- case to test.
	it("should apply properties containing refs to later children correctly", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "ObjectValue",
				Name = "Root",
				Properties = {
					Value = {
						Ref = "CHILD",
					},
				},
				Children = { "CHILD" },
			},

			CHILD = {
				ClassName = "Folder",
				Name = "Child",
				Properties = {},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		assert(PatchSet.isEmpty(unappliedPatch), "expected remaining patch to be empty")

		local root = instanceMap.fromIds["ROOT"]
		local child = instanceMap.fromIds["CHILD"]
		expect(root.Value).to.equal(child)
	end)

	it("should return a partial patch when applying invalid refs", function()
		local virtualInstances = {
			ROOT = {
				ClassName = "ObjectValue",
				Name = "Root",
				Properties = {
					Value = {
						Type = "Ref",
						Value = "SORRY",
					},
				},
				Children = {},
			},
		}

		local deferredRefs = {}
		local instanceMap = InstanceMap.new()
		local unappliedPatch = reifyInstance(deferredRefs, instanceMap, virtualInstances, "ROOT")

		applyDeferredRefs(instanceMap, deferredRefs, unappliedPatch)

		assert(not PatchSet.hasRemoves(unappliedPatch), "expected no removes")
		assert(not PatchSet.hasAdditions(unappliedPatch), "expected no additions")
		expect(#unappliedPatch.updated).to.equal(1)

		local update = unappliedPatch.updated[1]
		expect(update.id).to.equal("ROOT")
		expect(update.changedProperties.Value).to.equal(virtualInstances["ROOT"].Properties.Value)
	end)
end
