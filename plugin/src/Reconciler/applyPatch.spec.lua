return function()
	local applyPatch = require(script.Parent.applyPatch)

	local ForwardSyncPolicy = require(script.Parent.Parent.ForwardSyncPolicy)
	local InstanceMap = require(script.Parent.Parent.InstanceMap)
	local PatchSet = require(script.Parent.Parent.PatchSet)

	local container = Instance.new("Folder")

	it("should not enqueue an anchored-root change while applying a connected-part CFrame", function()
		const world = Instance.new("WorldModel")
		const root = Instance.new("Part")
		root.Anchored = true
		root.CFrame = CFrame.new(10, 5, 0)
		root.Parent = world
		const torso = Instance.new("Part")
		torso.CFrame = root.CFrame
		torso.Parent = world
		const joint = Instance.new("Motor6D")
		joint.Part0 = root
		joint.Part1 = torso
		joint.Parent = root
		world.Parent = workspace
		const map = InstanceMap.new()
		map.__isGameRunning = function()
			return false
		end
		map:insert("ROOT", root)
		map:insert("TORSO", torso)
		local rootChanges = 0
		map.onInstanceChanged = function(instance, propertyName)
			if instance == root and propertyName == "CFrame" then
				rootChanges += 1
			end
		end
		const original = root.CFrame
		const success, problem = pcall(function()
			root.CFrame = original + Vector3.new(1, 0, 0)
			task.wait()
			expect(rootChanges > 0).to.equal(true)
			root.CFrame = original
			task.wait()
			rootChanges = 0
			const encodedSuccess, encoded =
				require(script.Parent.Parent.Parent.Packages.RbxDom).EncodedValue.encodeNaive(CFrame.new(30, 5, 0))
			expect(encodedSuccess).to.equal(true)
			const patch = PatchSet.newEmpty()
			patch.updated = { { id = "TORSO", changedProperties = { CFrame = encoded } } }
			expect(PatchSet.isEmpty(applyPatch(map, patch))).to.equal(true)
			task.wait()
			expect(root.CFrame).to.equal(original)
			expect(torso.CFrame).to.equal(original)
			expect(rootChanges).to.equal(0)
		end)
		map:stop()
		world:Destroy()
		assert(success, problem)
	end)

	it(
		"should report direct and container joint activation moves as unapplied without changing ordinary sync",
		function()
			local root = Instance.new("Folder")
			local destination = Instance.new("Folder")
			destination.Parent = root
			local candidate = Instance.new("Folder")
			candidate.Parent = root
			local private = Instance.new("Part")
			private.Parent = root
			local joint = Instance.new("WeldConstraint")
			joint.Part1 = private
			joint.Parent = candidate
			local map = InstanceMap.new()
			map:insert("CONTAINER", candidate)
			map:insert("JOINT", joint)
			map:insert("DESTINATION", destination)
			local policy = { Root = root, Services = {}, ExcludedRoots = { [private] = true } }
			for _, id in { "JOINT", "CONTAINER" } do
				map.forwardSyncPolicy = policy
				local instance = map.fromIds[id]
				local previous = instance.Parent
				local patch = PatchSet.newEmpty()
				patch.updated = { { id = id, changedParent = "DESTINATION", changedProperties = {} } }
				local unapplied = applyPatch(map, patch, function() end, function() end)
				expect(#unapplied.updated).to.equal(1)
				expect(unapplied.updated[1].changedParent).to.equal("DESTINATION")
				expect(instance.Parent).to.equal(previous)
				expect(map.observedParents[instance]).to.equal(previous)
				map.forwardSyncPolicy = nil
				local ordinary = applyPatch(map, patch)
				expect(#ordinary.updated).to.equal(0)
				expect(instance.Parent).to.equal(destination)
				instance.Parent = previous
			end
			map:stop()
			root:Destroy()
		end
	)

	for _, drift in { "public parent", "Source", "attribute", "descendant" } do
		it(`should preserve a pending removal after a {drift} edit while earlier public work yields`, function()
			local instanceMap = InstanceMap.new()
			local root = Instance.new("Folder")
			local otherParent = Instance.new("Folder")
			otherParent.Parent = root
			local earlier = Instance.new("Folder")
			earlier.Parent = root
			local removed = Instance.new("Folder")
			removed.Parent = root
			local source = Instance.new("ModuleScript")
			source.Source = "return 1"
			source.Parent = removed
			instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
				protocolVersion = 18,
				syncDirection = "fs-to-studio",
				forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
			}, root)
			instanceMap:insert("EARLIER", earlier)
			instanceMap:insert("REMOVED", removed)
			instanceMap:insert("SOURCE", source)
			local patch = PatchSet.newEmpty()
			patch.updated = { { id = "EARLIER", changedName = "Applied", changedProperties = {} } }
			patch.removed = { "REMOVED" }
			local injected = false
			local success = pcall(applyPatch, instanceMap, patch, function()
				if earlier.Name == "Applied" and not injected then
					injected = true
					if drift == "public parent" then
						removed.Parent = otherParent
					elseif drift == "Source" then
						source.Source = "return 2"
					elseif drift == "attribute" then
						source:SetAttribute("EditedAfterReview", true)
					else
						Instance.new("Folder").Parent = removed
					end
				end
			end, function() end)
			expect(success).to.equal(false)
			expect(injected).to.equal(true)
			expect(earlier.Name).to.equal("Applied")
			expect(removed.Parent).to.equal(if drift == "public parent" then otherParent else root)
			expect(source.Parent).to.equal(removed)
			expect(instanceMap.fromIds.REMOVED).to.equal(removed)
			if drift == "Source" then
				expect(source.Source).to.equal("return 2")
			elseif drift == "attribute" then
				expect(source:GetAttribute("EditedAfterReview")).to.equal(true)
			elseif drift == "descendant" then
				expect(#removed:GetChildren()).to.equal(2)
			end
			instanceMap:stop()
			root:Destroy()
		end)
	end

	for _, beforeSubscriptions in { true, false } do
		it(
			`should refuse replacing edited Source {if beforeSubscriptions
				then "before guard subscriptions"
				else "after earlier public work"}`,
			function()
				local instanceMap = InstanceMap.new()
				local root = Instance.new("Folder")
				local earlier = Instance.new("Folder")
				earlier.Parent = root
				local previous = Instance.new("ModuleScript")
				previous.Source = "return 1"
				previous.Parent = root
				instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
					protocolVersion = 18,
					syncDirection = "fs-to-studio",
					forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
				}, root)
				instanceMap:insert("EARLIER", earlier)
				instanceMap:insert("REPLACED", previous)
				local accepted =
					{ [previous] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, previous) }
				local patch = PatchSet.newEmpty()
				patch.updated = {
					{ id = "EARLIER", changedName = "Applied", changedProperties = {} },
					{ id = "REPLACED", changedClassName = "Folder", changedProperties = {} },
				}
				local injected = false
				local success, problem = pcall(applyPatch, instanceMap, patch, function()
					if not injected and (beforeSubscriptions or earlier.Name == "Applied") then
						injected = true
						-- No wait delivers Changed here. The first variant predates all guard
						-- subscriptions, so only the original accepted physical evidence can refuse.
						previous.Source = "return 2"
					end
				end, function() end, accepted)
				expect(success).to.equal(false)
				expect(tostring(problem):find("pending removal target changed", 1, true) ~= nil).to.equal(true)
				expect(injected).to.equal(true)
				expect(earlier.Name == "Applied").to.equal(not beforeSubscriptions)
				expect(instanceMap.fromIds.REPLACED).to.equal(previous)
				expect(previous.Parent).to.equal(root)
				expect(previous.Source).to.equal("return 2")
				expect(accepted[previous].Values.Source).to.equal("return 1")
				expect(#root:GetChildren()).to.equal(2)
				expect(next(instanceMap.pausedUpdateInstances)).to.equal(nil)
				instanceMap:stop()
				root:Destroy()
			end
		)
	end

	for _, beforeSubscriptions in { true, false } do
		it(
			`should not take back a reviewed child reparented {if beforeSubscriptions
				then "before guard subscriptions"
				else "at a replacement transfer yield"}`,
			function()
				local instanceMap = InstanceMap.new()
				local root = Instance.new("Folder")
				local otherParent = Instance.new("Folder")
				otherParent.Parent = root
				local previous = Instance.new("Folder")
				previous.Parent = root
				local first = Instance.new("Folder")
				first.Parent = previous
				local retained = Instance.new("Folder")
				retained.Parent = previous
				instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
					protocolVersion = 18,
					syncDirection = "fs-to-studio",
					forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
				}, root)
				instanceMap:insert("REPLACED", previous)
				instanceMap:insert("FIRST", first)
				-- This child is deliberately untracked. Guarding only mapped children is unsafe.
				local accepted = {}
				for _, instance in { previous, first, retained } do
					accepted[instance] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, instance)
				end
				local patch = PatchSet.newEmpty()
				patch.updated = { { id = "REPLACED", changedClassName = "Model", changedProperties = {} } }
				local injected = false
				local success, problem = pcall(applyPatch, instanceMap, patch, function()
					if not injected and (beforeSubscriptions or first.Parent ~= previous) then
						injected = true
						-- The transfer list was captured before this callback. Do not wait for
						-- Parent signals before testing the physical evidence fence.
						retained.Parent = otherParent
					end
				end, function() end, accepted)
				expect(success).to.equal(false)
				expect(tostring(problem):find("pending removal target changed", 1, true) ~= nil).to.equal(true)
				expect(injected).to.equal(true)
				expect(previous.Parent).to.equal(root)
				expect(retained.Parent).to.equal(otherParent)
				expect(accepted[retained].Values.Parent).to.equal(previous)
				local replacement = instanceMap.fromIds.REPLACED
				if beforeSubscriptions then
					expect(replacement).to.equal(previous)
					expect(first.Parent).to.equal(previous)
				else
					-- Publication and the first owned transfer really committed. Preserve them
					-- without laundering the second child's independent move or detaching the old root.
					expect(replacement == previous).to.equal(false)
					expect(replacement.Parent).to.equal(root)
					expect(first.Parent).to.equal(replacement)
					expect(instanceMap.knownParents[first]).to.equal(replacement)
				end
				expect(instanceMap.fromInstances[retained]).to.equal(nil)
				expect(next(instanceMap.pausedUpdateInstances)).to.equal(nil)
				instanceMap:stop()
				root:Destroy()
			end
		)
	end

	it("should recheck a pending subtree after cooperative mapping cleanup and before detachment", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local removed = Instance.new("Folder")
		removed.Parent = root
		local source = Instance.new("ModuleScript")
		source.Source = "return 1"
		source.Parent = removed
		instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		instanceMap:insert("REMOVED", removed)
		instanceMap:insert("SOURCE", source)
		local patch = PatchSet.newEmpty()
		patch.removed = { "REMOVED" }
		local injected = false
		local success = pcall(applyPatch, instanceMap, patch, function()
			if instanceMap.fromIds.SOURCE == nil and not injected then
				injected = true
				source.Source = "return 2"
			end
		end, function() end)
		expect(success).to.equal(false)
		expect(injected).to.equal(true)
		expect(removed.Parent).to.equal(root)
		expect(source.Parent).to.equal(removed)
		expect(source.Source).to.equal("return 2")
		expect(instanceMap.fromIds.REMOVED).to.equal(removed)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should refuse undelivered Color drift against accepted evidence and the final removal fence", function()
		for _, beforeApply in { true, false } do
			local instanceMap = InstanceMap.new()
			local root = Instance.new("Folder")
			local removed = Instance.new("Folder")
			removed.Parent = root
			local part = Instance.new("Part")
			part.Color = Color3.new(1, 0, 0)
			part.Parent = removed
			instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
				protocolVersion = 18,
				syncDirection = "fs-to-studio",
				forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
			}, root)
			instanceMap:insert("REMOVED", removed)
			instanceMap:insert("PART", part)
			local accepted = {
				[removed] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, removed),
				[part] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, part),
			}
			local edited = Color3.new(0, 0, 1)
			if beforeApply then
				-- The edit predates guard subscriptions, so no Changed callback can see it.
				part.Color = edited
			end
			local patch = PatchSet.newEmpty()
			patch.removed = { "REMOVED" }
			local injected = beforeApply
			local success, problem = pcall(applyPatch, instanceMap, patch, function()
				if not injected and instanceMap.fromIds.PART == nil then
					injected = true
					-- No yield delivers Changed between this edit and final detachment.
					part.Color = edited
				end
			end, function() end, accepted)
			expect(success).to.equal(false)
			expect(tostring(problem):find("pending removal target changed", 1, true) ~= nil).to.equal(true)
			expect(injected).to.equal(true)
			expect(removed.Parent).to.equal(root)
			expect(part.Parent).to.equal(removed)
			expect(part.Color).to.equal(edited)
			expect(instanceMap.fromIds.REMOVED).to.equal(removed)
			expect(accepted[part].Values.Color).to.equal(Color3.new(1, 0, 0))
			instanceMap:stop()
			root:Destroy()
		end
	end)

	it("should not end confirmation while budgeting an unresolved deferred reference", function()
		local instanceMap = InstanceMap.new()
		local reference = Instance.new("ObjectValue")
		instanceMap:insert("REFERENCE", reference)
		local patch = PatchSet.newEmpty()
		patch.updated = { { id = "REFERENCE", changedProperties = { Value = { Ref = "MISSING" } } } }
		local mutations = 0
		local unapplied = applyPatch(instanceMap, patch, function()
			expect(mutations).to.equal(0)
		end, function()
			mutations += 1
		end)
		expect(mutations).to.equal(0)
		expect(unapplied.updated[1].changedProperties.Value.Ref).to.equal("MISSING")
		expect(reference.Value).to.equal(nil)
		instanceMap:stop()
		reference:Destroy()
	end)

	it("should permit authored updates and a retained child's escape before guarded removal", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local removed = Instance.new("Folder")
		removed.Parent = root
		local retained = Instance.new("ObjectValue")
		retained.Parent = removed
		retained.Value = removed
		retained:SetAttribute("Before", true)
		local laterReference = Instance.new("ObjectValue")
		laterReference.Parent = root
		instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		instanceMap:insert("ROOT", root)
		instanceMap:insert("REMOVED", removed)
		instanceMap:insert("RETAINED", retained)
		instanceMap:insert("LATER", laterReference)
		local accepted = {
			[removed] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, removed),
			[retained] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, retained),
		}
		local patch = PatchSet.newEmpty()
		patch.removed = { "REMOVED" }
		patch.updated = {
			{ id = "REMOVED", changedName = "Authored", changedProperties = {} },
			{
				id = "RETAINED",
				changedName = "Retained",
				changedParent = "ROOT",
				changedProperties = {
					Attributes = { Attributes = { After = { Bool = true } } },
					Value = { Ref = "ROOT" },
				},
			},
			{ id = "LATER", changedProperties = { Value = { Ref = "RETAINED" } } },
		}
		local unapplied = applyPatch(instanceMap, patch, function()
			if retained.Value == root then
				-- Deliver the retained Value change before processing the later reference.
				task.wait()
			end
		end, function() end, accepted)
		expect(PatchSet.isEmpty(unapplied)).to.equal(true)
		expect(removed.Parent).to.equal(nil)
		expect(removed.Name).to.equal("Authored")
		expect(retained.Value).to.equal(root)
		expect(laterReference.Value).to.equal(retained)
		expect(accepted[retained].Values.Value).to.equal(removed)
		expect(accepted[retained].Values.Attributes.Before).to.equal(true)
		expect(retained:GetAttribute("Before")).to.equal(nil)
		expect(retained:GetAttribute("After")).to.equal(true)
		expect(retained.Parent).to.equal(root)
		expect(retained.Name).to.equal("Retained")
		expect(instanceMap.fromIds.RETAINED).to.equal(retained)
		expect(instanceMap.fromIds.REMOVED).to.equal(nil)
		instanceMap:stop()
		removed:Destroy()
		root:Destroy()
	end)

	it("should refuse a retained Folder reparented to its reviewed ancestor after an authored escape", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local removed = Instance.new("Folder")
		removed.Parent = root
		local retained = Instance.new("Folder")
		retained.Parent = removed
		instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		instanceMap:insert("ROOT", root)
		instanceMap:insert("REMOVED", removed)
		instanceMap:insert("RETAINED", retained)
		local accepted = {
			[removed] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, removed),
			[retained] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, retained),
		}
		local patch = PatchSet.newEmpty()
		patch.removed = { "REMOVED" }
		patch.updated = { { id = "RETAINED", changedParent = "ROOT", changedProperties = {} } }
		local injected = false
		local success, problem = pcall(applyPatch, instanceMap, patch, function()
			if retained.Parent == root and not injected then
				injected = true
				task.wait()
				retained.Parent = removed
			end
		end, function() end, accepted)
		expect(success).to.equal(false)
		expect(tostring(problem):find("pending removal target changed", 1, true) ~= nil).to.equal(true)
		expect(injected).to.equal(true)
		expect(removed.Parent).to.equal(root)
		expect(retained.Parent).to.equal(removed)
		expect(instanceMap.fromIds.RETAINED).to.equal(retained)
		expect(instanceMap.fromIds.REMOVED).to.equal(removed)
		expect(accepted[retained].Values.Parent).to.equal(removed)
		instanceMap:stop()
		root:Destroy()
	end)

	for property, value in
		{
			brickColor = BrickColor.new("Bright red"),
			BrickColor = BrickColor.new("Bright red"),
			CFrame = CFrame.new(7, 8, 9) * CFrame.Angles(0.2, 0.4, 0.6),
			Color = Color3.new(0.1, 0.5, 0.9),
			Orientation = Vector3.new(20, 40, 60),
			Position = Vector3.new(7, 8, 9),
			Rotation = Vector3.new(20, 40, 60),
		}
	do
		it(`should preserve a real Part's authored {property} projections through move-out and removal`, function()
			local instanceMap = InstanceMap.new()
			local root = Instance.new("Folder")
			local removed = Instance.new("Folder")
			removed.Parent = root
			local part = Instance.new("Part")
			part.Anchored = true
			part.Parent = removed
			instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
				protocolVersion = 18,
				syncDirection = "fs-to-studio",
				forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
			}, root)
			instanceMap:insert("ROOT", root)
			instanceMap:insert("REMOVED", removed)
			instanceMap:insert("PART", part)
			local accepted = {
				[removed] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, removed),
				[part] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, part),
			}
			local before = accepted[part].Values[property]
			local encodeSuccess, encoded =
				require(script.Parent.Parent.Parent.Packages.RbxDom).EncodedValue.encodeNaive(value)
			expect(encodeSuccess).to.equal(true)
			local patch = PatchSet.newEmpty()
			patch.removed = { "REMOVED" }
			patch.updated = { { id = "PART", changedParent = "ROOT", changedProperties = { [property] = encoded } } }
			local delivered = false
			local unapplied = applyPatch(instanceMap, patch, function()
				if part[property] ~= before and not delivered then
					delivered = true
					task.wait()
				end
			end, function() end, accepted)
			expect(PatchSet.isEmpty(unapplied)).to.equal(true)
			expect(delivered).to.equal(true)
			expect(part[property] ~= before).to.equal(true)
			expect(part.Parent).to.equal(root)
			expect(removed.Parent).to.equal(nil)
			expect(accepted[part].Values[property]).to.equal(before)
			instanceMap:stop()
			removed:Destroy()
			root:Destroy()
		end)
	end

	it("should keep unrelated evidence immutable across an authored setter", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local removed = Instance.new("Folder")
		removed.Parent = root
		local retained = Instance.new("Folder")
		retained.Parent = removed
		instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		instanceMap:insert("REMOVED", removed)
		instanceMap:insert("RETAINED", retained)
		-- Simulate unrelated drift inside a setter, before its completion fence.
		instanceMap.applyStructuralProperty = function(_, instance, property, value)
			instance[property] = value
			instance:SetAttribute("LocalEdit", true)
			return true
		end
		local patch = PatchSet.newEmpty()
		patch.removed = { "REMOVED" }
		patch.updated = { { id = "RETAINED", changedName = "Authored", changedProperties = {} } }
		local success = pcall(applyPatch, instanceMap, patch, function() end, function() end)
		expect(success).to.equal(false)
		expect(removed.Parent).to.equal(root)
		expect(retained.Name).to.equal("Authored")
		expect(retained:GetAttribute("LocalEdit")).to.equal(true)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should refuse removal while Source is merely accepted and close its unissued access token", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local source = Instance.new("ModuleScript")
		source.Source = "return 1"
		source.Parent = root
		instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		instanceMap:insert("SOURCE", source)
		local operation = { Status = "pending" }
		local access
		instanceMap.setSource = function(_, _, _, _, _, guard)
			access = guard
			expect(guard()).to.equal(true)
			return operation
		end
		local patch = PatchSet.newEmpty()
		patch.removed = { "SOURCE" }
		patch.updated = { { id = "SOURCE", changedProperties = { Source = { String = "return 2" } } } }
		local success, problem = pcall(applyPatch, instanceMap, patch, function() end, function() end)
		expect(success).to.equal(false)
		expect(tostring(problem):find("has not committed", 1, true) ~= nil).to.equal(true)
		expect(access()).to.equal(false)
		expect(operation.Status).to.equal("pending")
		expect(source.Source).to.equal("return 1")
		expect(source.Parent).to.equal(root)
		expect(instanceMap.fromIds.SOURCE).to.equal(source)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should refuse detachment after a failed Attributes write partially commits", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local removed = Instance.new("Folder")
		removed:SetAttribute("Before", true)
		removed.Parent = root
		instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		instanceMap:insert("REMOVED", removed)
		local accepted = { [removed] = ForwardSyncPolicy.captureRemoval(instanceMap.forwardSyncPolicy, removed) }
		local patch = PatchSet.newEmpty()
		patch.removed = { "REMOVED" }
		patch.updated = {
			{
				id = "REMOVED",
				changedProperties = {
					Attributes = { Attributes = { ["After"] = { Bool = true }, ["Invalid Name"] = { Bool = true } } },
				},
			},
		}
		local success = pcall(applyPatch, instanceMap, patch, function() end, function() end, accepted)
		expect(success).to.equal(false)
		expect(removed.Parent).to.equal(root)
		-- Preserve real partial work, but never call it an accepted removal baseline.
		expect(removed:GetAttribute("Before")).to.equal(nil)
		expect(removed:GetAttribute("After")).to.equal(true)
		expect(accepted[removed].Values.Attributes.Before).to.equal(true)
		expect(accepted[removed].Values.Attributes.After).to.equal(nil)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should not authorize the requested value after a failed write", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local removed = Instance.new("Folder")
		removed.Parent = root
		instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		instanceMap:insert("REMOVED", removed)
		local attempted = false
		instanceMap.applyStructuralProperty = function()
			attempted = true
			return false
		end
		local patch = PatchSet.newEmpty()
		patch.removed = { "REMOVED" }
		patch.updated = { { id = "REMOVED", changedName = "NeverCommitted", changedProperties = {} } }
		local success = pcall(applyPatch, instanceMap, patch, function()
			if attempted then
				removed.Name = "NeverCommitted"
			end
		end, function() end)
		expect(success).to.equal(false)
		expect(attempted).to.equal(true)
		expect(removed.Name).to.equal("NeverCommitted")
		expect(removed.Parent).to.equal(root)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should propagate cancellation between updates without leaving update suppression", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local first = Instance.new("Folder")
		local second = Instance.new("Folder")
		first.Parent = root
		second.Parent = root
		instanceMap:insert("FIRST", first)
		instanceMap:insert("SECOND", second)
		local patch = PatchSet.newEmpty()
		patch.updated = {
			{ id = "FIRST", changedName = "Applied", changedProperties = {} },
			{ id = "SECOND", changedName = "NotApplied", changedProperties = {} },
		}
		local cancelled = {}
		local success, problem = pcall(applyPatch, instanceMap, patch, function()
			if first.Name == "Applied" then
				error(cancelled, 0)
			end
		end)
		expect(success).to.equal(false)
		expect(problem).to.equal(cancelled)
		expect(first.Name).to.equal("Applied")
		expect(second.Name).to.equal("Folder")
		expect(next(instanceMap.pausedUpdateInstances)).to.equal(nil)
		expect(instanceMap.fromIds.FIRST).to.equal(first)
		expect(instanceMap.fromInstances[first]).to.equal("FIRST")
		instanceMap:stop()
		root:Destroy()
	end)

	it("should stop a partial removal without swallowing cancellation or applying references", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local first = Instance.new("Folder")
		local second = Instance.new("Folder")
		local reference = Instance.new("ObjectValue")
		first.Parent = root
		second.Parent = root
		instanceMap:insert("ROOT", root)
		instanceMap:insert("FIRST", first)
		instanceMap:insert("SECOND", second)
		instanceMap:insert("REFERENCE", reference)
		local patch = PatchSet.newEmpty()
		patch.removed = { "ROOT" }
		patch.updated = { { id = "REFERENCE", changedProperties = { Value = { Ref = "SECOND" } } } }
		local cancelled = {}
		local success, problem = pcall(applyPatch, instanceMap, patch, function()
			if instanceMap.fromIds.FIRST == nil or instanceMap.fromIds.SECOND == nil then
				error(cancelled, 0)
			end
		end)
		expect(success).to.equal(false)
		expect(problem).to.equal(cancelled)
		local retired = if instanceMap.fromIds.FIRST == nil then first else second
		local retained = if retired == first then second else first
		expect(instanceMap.fromInstances[retired]).to.equal(nil)
		expect(instanceMap.instancesToSignal[retired]).to.equal(nil)
		expect(instanceMap.fromInstances[retained] ~= nil).to.equal(true)
		expect(first.Parent).to.equal(root)
		expect(second.Parent).to.equal(root)
		expect(instanceMap.fromIds.ROOT).to.equal(root)
		expect(reference.Value).to.equal(nil)
		expect(next(instanceMap.pausedUpdateInstances)).to.equal(nil)
		instanceMap:stop()
		root:Destroy()
		reference:Destroy()
	end)

	it("should preserve moved children and deferred references during budgeted ancestor removal", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local removed = Instance.new("Folder")
		local retained = Instance.new("Folder")
		local reference = Instance.new("ObjectValue")
		removed.Parent = root
		retained.Parent = removed
		reference.Parent = root
		instanceMap:insert("ROOT", root)
		instanceMap:insert("REMOVED", removed)
		instanceMap:insert("RETAINED", retained)
		instanceMap:insert("REFERENCE", reference)
		local patch = PatchSet.newEmpty()
		patch.removed = { "REMOVED" }
		patch.updated = {
			{ id = "RETAINED", changedParent = "ROOT", changedProperties = {} },
			{ id = "REFERENCE", changedProperties = { Value = { Ref = "RETAINED" } } },
		}
		local steps = 0
		local unapplied = applyPatch(instanceMap, patch, function()
			steps += 1
		end)
		expect(PatchSet.isEmpty(unapplied)).to.equal(true)
		expect(steps > 4).to.equal(true)
		expect(retained.Parent).to.equal(root)
		expect(reference.Value).to.equal(retained)
		expect(instanceMap.fromIds.RETAINED).to.equal(retained)
		expect(instanceMap.fromIds.REMOVED).to.equal(nil)
		expect(removed.Parent).to.equal(nil)
		instanceMap:stop()
		removed:Destroy()
		root:Destroy()
	end)

	it("should propagate removal hierarchy failures before detachment or deferred references", function()
		local instanceMap = InstanceMap.new()
		local outer = Instance.new("Folder")
		local root = Instance.new("Folder")
		local child = Instance.new("Folder")
		local incoming = Instance.new("Folder")
		local reference = Instance.new("ObjectValue")
		root.Parent = outer
		child.Parent = root
		incoming.Parent = outer
		reference.Parent = outer
		instanceMap:insert("ROOT", root)
		instanceMap:insert("CHILD", child)
		instanceMap:insert("INCOMING", incoming)
		instanceMap:insert("REFERENCE", reference)
		local patch = PatchSet.newEmpty()
		patch.removed = { "ROOT" }
		patch.updated = { { id = "REFERENCE", changedProperties = { Value = { Ref = "INCOMING" } } } }
		local success, problem = pcall(applyPatch, instanceMap, patch, function()
			if instanceMap.fromIds.CHILD == nil then
				incoming.Parent = root
			end
		end)
		expect(success).to.equal(false)
		expect(tostring(problem):find("removal hierarchy changed", 1, true) ~= nil).to.equal(true)
		expect(root.Parent).to.equal(outer)
		expect(instanceMap.fromIds.ROOT).to.equal(root)
		expect(instanceMap.fromIds.INCOMING).to.equal(incoming)
		expect(instanceMap.instancesToSignal[child]).to.equal(nil)
		expect(reference.Value).to.equal(nil)
		expect(next(instanceMap.pausedUpdateInstances)).to.equal(nil)
		instanceMap:stop()
		outer:Destroy()
	end)

	it("should refuse an excluded intermediate class replacement despite a legal final move", function()
		for _, cooperative in { false, true } do
			local instanceMap = InstanceMap.new()
			local root = Instance.new("Folder")
			local storage = Instance.new("Folder")
			storage.Name = "ServerStorage"
			storage.Parent = root
			local previous = Instance.new("Folder")
			previous.Name = "Public"
			previous.Parent = storage
			local destination = Instance.new("Folder")
			destination.Parent = storage
			instanceMap:insert("ROOT", root)
			instanceMap:insert("STORAGE", storage)
			instanceMap:insert("REPLACED", previous)
			instanceMap:insert("DESTINATION", destination)
			instanceMap.forwardSyncPolicy = {
				Root = root,
				Services = { ServerStorage = { Private = true } },
				ExcludedRoots = {},
			}
			local observations = 0
			instanceMap.__connectSignals = function()
				observations += 1
			end
			local patch = PatchSet.newEmpty()
			patch.updated = {
				{
					id = "REPLACED",
					changedClassName = "Model",
					changedName = "Private",
					changedParent = "DESTINATION",
					changedProperties = {},
				},
			}
			-- Combined validation accepts the final path. Reify must reject the actual
			-- ServerStorage/Private publication before replacing maps or observers.
			ForwardSyncPolicy.validatePatch(instanceMap.forwardSyncPolicy, patch, instanceMap)
			local success, problem = pcall(applyPatch, instanceMap, patch, if cooperative then function() end else nil)
			expect(success).to.equal(false)
			expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
			expect(#storage:GetChildren()).to.equal(2)
			expect(#destination:GetChildren()).to.equal(0)
			expect(previous.Parent).to.equal(storage)
			expect(previous.Name).to.equal("Public")
			expect(instanceMap.fromIds.REPLACED).to.equal(previous)
			expect(instanceMap.fromInstances[previous]).to.equal("REPLACED")
			expect(instanceMap.instancesToSignal[previous] ~= nil).to.equal(true)
			expect(observations).to.equal(0)
			expect(next(instanceMap.pausedUpdateInstances)).to.equal(nil)
			expect(next(instanceMap.forwardSyncPolicy.ExcludedRoots)).to.equal(nil)
			instanceMap:stop()
			root:Destroy()
		end
	end)

	it("should refuse scalar work after a step moves its target into a protected subtree", function()
		-- Check both preparation and the final assignment, without relying on observers
		-- or an actual scheduler yield to notice the ancestry change.
		for _, boundary in { 3, 4 } do
			local root = {}
			local private = { Name = "Private", Parent = root }
			local accesses = 0
			local instance = setmetatable({ Name = "Public", Parent = root }, {
				__index = function(_, key)
					accesses += 1
					error(`A protected scalar target must not expose "{tostring(key)}".`, 0)
				end,
				__newindex = function(_, key)
					accesses += 1
					error(`A protected scalar target must not assign "{tostring(key)}".`, 0)
				end,
			})
			local instanceMap = {
				fromIds = { TARGET = instance },
				forwardSyncPolicy = { Root = root, Services = {}, ExcludedRoots = { [private] = true } },
				pauseInstance = function() end,
				unpauseAllInstances = function() end,
			}
			local patch = PatchSet.newEmpty()
			patch.updated = { { id = "TARGET", changedProperties = { Value = { String = "Forbidden" } } } }
			local steps = 0
			local success, problem = pcall(applyPatch, instanceMap, patch, function()
				steps += 1
				if steps == boundary then
					instance.Parent = private
				end
			end)
			expect(success).to.equal(false)
			expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
			expect(steps).to.equal(boundary)
			expect(accesses).to.equal(0)
		end
	end)

	it("should refuse sticky roots entering a class replacement before reify, transfer or detachment", function()
		-- With no properties, steps 3, 4 and 5 are reify entry, child transfer and
		-- final detachment. Boundary 0 models entry before applying the patch.
		for _, boundary in { 0, 3, 4, 5 } do
			local instanceMap = InstanceMap.new()
			local root = Instance.new("Folder")
			local storage = Instance.new("Folder")
			storage.Name = "ServerStorage"
			storage.Parent = root
			local previous = Instance.new("Folder")
			previous.Parent = storage
			local child = Instance.new("Folder")
			child.Parent = previous
			local private = Instance.new("Folder")
			private.Name = "Private"
			private.Parent = storage
			local privateChild = Instance.new("Folder")
			privateChild.Parent = private
			instanceMap:insert("REPLACED", previous)
			instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
				protocolVersion = 18,
				syncDirection = "fs-to-studio",
				forwardSyncPolicy = {
					excludedChildren = { { service = "ServerStorage", child = "Private" } },
					requireInitialConfirmation = true,
				},
			}, root)
			ForwardSyncPolicy.excludesChild(instanceMap.forwardSyncPolicy, storage, private)
			local patch = PatchSet.newEmpty()
			patch.updated = { { id = "REPLACED", changedClassName = "Model", changedProperties = {} } }
			if boundary == 0 then
				private.Parent = previous
			end
			local steps = 0
			local success, problem = pcall(applyPatch, instanceMap, patch, function()
				steps += 1
				if steps == boundary then
					private.Parent = previous
				end
			end)
			expect(success).to.equal(false)
			expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
			expect(previous.Parent).to.equal(storage)
			expect(private.Parent).to.equal(previous)
			expect(privateChild.Parent).to.equal(private)
			if boundary <= 3 then
				expect(instanceMap.fromIds.REPLACED).to.equal(previous)
				expect(instanceMap.instancesToSignal[previous] ~= nil).to.equal(true)
			end
			if boundary < 5 then
				expect(child.Parent).to.equal(previous)
			else
				-- A completed public transfer remains applied after refusal.
				expect(child.Parent).to.equal(instanceMap.fromIds.REPLACED)
			end
			expect(next(instanceMap.pausedUpdateInstances)).to.equal(nil)
			instanceMap:stop()
			root:Destroy()
		end
	end)

	it("should refuse transfer of a snapshotted untracked child that moved into a protected root", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local previous = Instance.new("Folder")
		previous.Parent = root
		local child = Instance.new("Folder")
		child.Parent = previous
		local private = Instance.new("Folder")
		private.Parent = root
		instanceMap:insert("REPLACED", previous)
		instanceMap.forwardSyncPolicy = {
			Root = root,
			Services = {},
			ExcludedRoots = { [private] = true },
		}
		local patch = PatchSet.newEmpty()
		patch.updated = { { id = "REPLACED", changedClassName = "Model", changedProperties = {} } }
		local steps = 0
		local success, problem = pcall(applyPatch, instanceMap, patch, function()
			steps += 1
			if steps == 4 then
				child.Parent = private
			end
		end)
		expect(success).to.equal(false)
		expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
		expect(child.Parent).to.equal(private)
		expect(previous.Parent).to.equal(root)
		instanceMap:stop()
		root:Destroy()
	end)

	for _, guarded in { false, true } do
		it(
			`should keep replaced identities, child order and references coherent while {if guarded
				then "guarded"
				else "budgeted"}`,
			function()
				local instanceMap = InstanceMap.new()
				local root = Instance.new("Folder")
				local previous = Instance.new("Folder")
				local first = Instance.new("Folder")
				local second = Instance.new("Folder")
				local untracked = Instance.new("Folder")
				local reference = Instance.new("ObjectValue")
				previous.Parent = root
				first.Parent = previous
				second.Parent = previous
				untracked.Parent = previous
				reference.Parent = root
				instanceMap:insert("ROOT", root)
				instanceMap:insert("REPLACED", previous)
				instanceMap:insert("FIRST", first)
				instanceMap:insert("SECOND", second)
				instanceMap:insert("REFERENCE", reference)
				if guarded then
					instanceMap.forwardSyncPolicy = ForwardSyncPolicy.new({
						protocolVersion = 18,
						syncDirection = "fs-to-studio",
						forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
					}, root)
				end
				local patch = PatchSet.newEmpty()
				patch.updated = {
					{ id = "REPLACED", changedClassName = "Model", changedProperties = {} },
					{ id = "REFERENCE", changedProperties = { Value = { Ref = "REPLACED" } } },
				}
				local unapplied = applyPatch(
					instanceMap,
					patch,
					function() end,
					if guarded then function() end else nil
				)
				expect(PatchSet.isEmpty(unapplied)).to.equal(true)
				local replacement = instanceMap.fromIds.REPLACED
				expect(replacement.ClassName).to.equal("Model")
				expect(replacement.Parent).to.equal(root)
				expect(previous.Parent).to.equal(nil)
				expect(instanceMap.fromInstances[previous]).to.equal(nil)
				local children = replacement:GetChildren()
				expect(children[1]).to.equal(first)
				expect(children[2]).to.equal(second)
				expect(children[3]).to.equal(untracked)
				expect(instanceMap.fromInstances[untracked]).to.equal(nil)
				expect(reference.Value).to.equal(replacement)
				instanceMap:stop()
				previous:Destroy()
				root:Destroy()
			end
		)
	end

	it("should retire Part observers and queued edits after class replacement and disk removal", function()
		local createPatchSet = require(script.Parent.Parent.ChangeBatcher.createPatchSet)
		local changes = {}
		local instanceMap = InstanceMap.new(function(instance, propertyName)
			changes[instance] = changes[instance] or {}
			changes[instance][propertyName] = true
		end)
		instanceMap.__isGameRunning = function()
			return false
		end
		local root = Instance.new("Folder")
		local part = Instance.new("Part")
		part.Parent = root
		instanceMap:insert("ROOT", root)
		instanceMap:insert("EDITED", part)
		part.Size = Vector3.new(8, 4, 2)
		instanceMap:__maybeFireInstanceChanged(part, "Size")

		local replacement = PatchSet.newEmpty()
		replacement.updated = { { id = "EDITED", changedClassName = "Folder", changedProperties = {} } }
		expect(PatchSet.isEmpty(applyPatch(instanceMap, replacement))).to.equal(true)
		local folder = instanceMap.fromIds.EDITED
		expect(folder.ClassName).to.equal("Folder")
		expect(folder.Parent).to.equal(root)
		expect(part.Parent).to.equal(nil)
		expect(instanceMap.fromInstances[part]).to.equal(nil)
		expect(instanceMap.instancesToSignal[part]).to.equal(nil)
		-- Explicitly deliver callbacks that might have been queued before disconnection.
		instanceMap:__maybeFireInstanceChanged(part, "Parent")
		instanceMap:__maybeFireInstanceChanged(part, "Size")
		expect(PatchSet.isEmpty(createPatchSet(instanceMap, changes))).to.equal(true)

		folder.Name = "Pending local name"
		instanceMap:__maybeFireInstanceChanged(folder, "Name")
		local removal = PatchSet.newEmpty()
		removal.removed = { "EDITED" }
		expect(PatchSet.isEmpty(applyPatch(instanceMap, removal))).to.equal(true)
		instanceMap:__maybeFireInstanceChanged(folder, "Parent")
		instanceMap:__maybeFireInstanceChanged(folder, "Name")
		expect(instanceMap.fromIds.EDITED).to.equal(nil)
		expect(instanceMap.fromInstances[folder]).to.equal(nil)
		expect(instanceMap.instancesToSignal[folder]).to.equal(nil)
		expect(PatchSet.isEmpty(createPatchSet(instanceMap, changes))).to.equal(true)
		instanceMap:stop()
		part:Destroy()
		folder:Destroy()
		root:Destroy()
	end)

	it("should close its profiling scope when applying a patch throws", function()
		local Reconciler = require(script.Parent)
		local Timer = require(script.Parent.Parent.Timer)
		local instanceMap = InstanceMap.new()
		local reconciler = Reconciler.new(instanceMap)
		local worker = coroutine.create(function()
			Timer.start("ApplyPatchTest.Outer")
			local ok = pcall(reconciler.applyPatch, reconciler, nil)
			local entries = Timer._entries[coroutine.running()]
			local count = #entries
			local label = entries[1].Label
			while Timer._entries[coroutine.running()] do
				Timer.stop()
			end
			return ok, count, label
		end)
		local resumed, applied, count, label = coroutine.resume(worker)
		instanceMap:stop()
		assert(resumed, applied)
		expect(applied).to.equal(false)
		expect(count).to.equal(1)
		expect(label).to.equal("ApplyPatchTest.Outer")
		expect(Timer._entries[worker]).to.equal(nil)
	end)

	-- The server announces a subtree Studio created. Studio already holds the
	-- root, so only a child that exists on disk alone may be created.
	it("should add only unknown children under an announced subtree Studio already has", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local created = Instance.new("Folder")
		created.Name = "Created"
		created.Parent = root
		instanceMap:insert("ROOT", root)
		instanceMap:insert("CREATED", created)
		local patch = PatchSet.newEmpty()
		patch.added = {
			CREATED = {
				Id = "CREATED",
				Parent = "ROOT",
				Name = "Created",
				ClassName = "Folder",
				Properties = {},
				Children = { "DISK_ONLY" },
			},
			DISK_ONLY = {
				Id = "DISK_ONLY",
				Parent = "CREATED",
				Name = "DiskOnly",
				ClassName = "Folder",
				Properties = {},
				Children = {},
			},
		}
		local unapplied = applyPatch(instanceMap, patch)
		assert(PatchSet.isEmpty(unapplied), "expected the whole patch to apply")
		expect(#root:GetChildren()).to.equal(1)
		expect(root.Created).to.equal(created)
		expect(#created:GetChildren()).to.equal(1)
		expect(instanceMap.fromIds.DISK_ONLY.Parent).to.equal(created)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should not lose local structure after an empty guarded update pauses the instance", function()
		for _, className in { "Folder", "StringValue" } do
			local reports = {}
			local instanceMap = InstanceMap.new(function(_, propertyName)
				reports[propertyName] = (reports[propertyName] or 0) + 1
			end)
			instanceMap.__isGameRunning = function()
				return false
			end
			local root = Instance.new("Folder")
			local target = Instance.new("Folder")
			target.Parent = root
			local instance = Instance.new(className)
			instance.Parent = root
			instanceMap:insert("INSTANCE", instance)
			local patch = PatchSet.newEmpty()
			patch.updated = { { id = "INSTANCE", changedProperties = {} } }
			expect(PatchSet.isEmpty(applyPatch(instanceMap, patch))).to.equal(true)
			instance.Parent = target
			instance.Name = "Local intent"
			task.wait()
			expect(reports.Parent).to.equal(1)
			expect(reports.Name).to.equal(1)
			expect(instanceMap.knownParents[instance]).to.equal(root)
			instanceMap:stop()
			root:Destroy()
		end
	end)

	it("should suppress explicit remote structure but report later local structure in the same frame", function()
		for _, className in { "Folder", "StringValue" } do
			local reports = {}
			local instanceMap = InstanceMap.new(function(_, propertyName)
				reports[propertyName] = (reports[propertyName] or 0) + 1
			end)
			instanceMap.__isGameRunning = function()
				return false
			end
			local root = Instance.new("Folder")
			local target = Instance.new("Folder")
			target.Parent = root
			local instance = Instance.new(className)
			instance.Parent = root
			instanceMap:insert("INSTANCE", instance)
			instanceMap:insert("TARGET", target)
			local patch = PatchSet.newEmpty()
			patch.updated = {
				{ id = "INSTANCE", changedName = "Server intent", changedParent = "TARGET", changedProperties = {} },
			}
			expect(PatchSet.isEmpty(applyPatch(instanceMap, patch))).to.equal(true)
			task.wait()
			expect(next(reports)).to.equal(nil)
			instanceMap:pauseInstance(instance)
			instance.Parent = root
			instance.Name = "Local intent"
			task.wait()
			expect(reports.Parent).to.equal(1)
			expect(reports.Name).to.equal(1)
			expect(instanceMap.knownParents[instance]).to.equal(target)
			instanceMap:stop()
			root:Destroy()
		end
	end)

	-- Metadata has nothing to apply in Studio. Leaving it unapplied would make
	-- the sync fallback replace the instance, alone or alongside a rename.
	it("should apply metadata changes without touching the instance", function()
		for _, renamed in { false, true } do
			local instanceMap = InstanceMap.new()
			local instance = Instance.new("Part")
			instance.Name = "Moved"
			instance.Parent = container
			instanceMap:insert("MOVED", instance)
			local patch = PatchSet.newEmpty()
			table.insert(patch.updated, {
				id = "MOVED",
				changedName = if renamed then "Renamed" else nil,
				changedMetadata = { ignoreUnknownInstances = false },
				changedProperties = {},
			})
			local unapplied = applyPatch(instanceMap, patch)
			assert(PatchSet.isEmpty(unapplied), "expected the whole patch to apply")
			expect(instanceMap.fromIds.MOVED).to.equal(instance)
			expect(instance.Name).to.equal(if renamed then "Renamed" else "Moved")
			instanceMap:stop()
			instance:Destroy()
		end
	end)

	it("should restore remove-and-add subtrees whether their old IDs are still mapped or absent", function()
		for _, mapped in { false, true } do
			local instanceMap = InstanceMap.new()
			local root = Instance.new("Folder")
			local original = Instance.new("Folder")
			original.Name = "Speculative"
			original.Parent = root
			local oldChild = Instance.new("Folder")
			oldChild.Parent = original
			instanceMap:insert("ROOT", root)
			if mapped then
				instanceMap:insert("RESTORED", original)
				instanceMap:insert("CHILD", oldChild)
			else
				original.Parent = nil
			end
			local patch = PatchSet.newEmpty()
			patch.removed = { "RESTORED" }
			patch.added = {
				RESTORED = {
					Id = "RESTORED",
					Parent = "ROOT",
					Name = "Authoritative",
					ClassName = "Folder",
					Properties = {},
					Children = { "CHILD" },
				},
				CHILD = {
					Id = "CHILD",
					Parent = "RESTORED",
					Name = "RestoredChild",
					ClassName = "Folder",
					Properties = {},
					Children = {},
				},
			}
			expect(PatchSet.isEmpty(applyPatch(instanceMap, patch))).to.equal(true)
			local restored = instanceMap.fromIds.RESTORED
			expect(restored ~= original).to.equal(true)
			expect(restored.Name).to.equal("Authoritative")
			expect(restored.Parent).to.equal(root)
			expect(instanceMap.fromIds.CHILD.Parent).to.equal(restored)
			expect(instanceMap.fromIds.CHILD.Name).to.equal("RestoredChild")
			expect(instanceMap.fromIds.CHILD ~= oldChild).to.equal(true)
			expect(#root:GetChildren()).to.equal(1)
			instanceMap:stop()
			root:Destroy()
			original:Destroy()
		end
	end)

	it("should restore children to a replaced authoritative parent after an unmanaged move", function()
		local createPatchSet = require(script.Parent.Parent.ChangeBatcher.createPatchSet)
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local original = Instance.new("Folder")
		original.Name = "Parent"
		original.Parent = root
		local child = Instance.new("Folder")
		child.Parent = original
		local unmanaged = Instance.new("Folder")
		instanceMap:insert("ROOT", root)
		instanceMap:insert("PARENT", original)
		instanceMap:insert("CHILD", child)
		local patch = PatchSet.newEmpty()
		patch.updated = {
			{ id = "PARENT", changedClassName = "ModuleScript", changedProperties = {} },
		}
		assert(PatchSet.isEmpty(applyPatch(instanceMap, patch)))
		local replacement = instanceMap.fromIds.PARENT
		expect(replacement == original).to.equal(false)
		expect(child.Parent).to.equal(replacement)
		expect(instanceMap.knownParents[child]).to.equal(replacement)
		instanceMap:unpauseAllInstances()
		child.Parent = unmanaged
		local rejected = createPatchSet(instanceMap, { [child] = { Parent = true } })
		expect(PatchSet.isEmpty(rejected)).to.equal(true)
		expect(child.Parent).to.equal(replacement)
		expect(instanceMap.fromIds.CHILD).to.equal(child)
		instanceMap:stop()
		root:Destroy()
		original:Destroy()
		unmanaged:Destroy()
	end)

	it("should move the same instance with its children and references intact", function()
		local instanceMap = InstanceMap.new()
		local source = Instance.new("Folder")
		local destination = Instance.new("Folder")
		local part = Instance.new("Part")
		part.Parent = source
		local child = Instance.new("Folder")
		child.Parent = part
		local reference = Instance.new("ObjectValue")
		reference.Value = part
		instanceMap:insert("PART", part)
		instanceMap:insert("DESTINATION", destination)
		local patch = PatchSet.newEmpty()
		patch.updated = {
			{
				id = "PART",
				changedParent = "DESTINATION",
				changedName = "Moved",
				changedProperties = {
					Transparency = { Float32 = 0.5 },
				},
			},
		}
		local unapplied = applyPatch(instanceMap, patch)
		expect(PatchSet.isEmpty(unapplied)).to.equal(true)
		expect(instanceMap.fromIds.PART).to.equal(part)
		expect(part.Parent).to.equal(destination)
		expect(part.Name).to.equal("Moved")
		expect(part.Transparency).to.equal(0.5)
		expect(child.Parent).to.equal(part)
		expect(reference.Value).to.equal(part)
		expect(instanceMap.knownParents[part]).to.equal(destination)
		instanceMap:stop()
		source:Destroy()
		destination:Destroy()
		reference:Destroy()
	end)

	it("should preserve only unapplied structural changes for missing and cyclic destinations", function()
		for _, destinationId in { "MISSING", "CHILD", "PART" } do
			local instanceMap = InstanceMap.new()
			local source = Instance.new("Folder")
			local part = Instance.new("Part")
			part.Parent = source
			local child = Instance.new("Folder")
			child.Parent = part
			instanceMap:insert("PART", part)
			instanceMap:insert("CHILD", child)
			local patch = PatchSet.newEmpty()
			patch.updated = {
				{ id = "PART", changedParent = destinationId, changedName = "Kept", changedProperties = {} },
			}
			local unapplied = applyPatch(instanceMap, patch)
			expect(#unapplied.updated).to.equal(1)
			expect(unapplied.updated[1].changedParent).to.equal(destinationId)
			expect(unapplied.updated[1].changedName).to.equal(nil)
			expect(instanceMap.fromIds.PART).to.equal(part)
			expect(part.Parent).to.equal(source)
			expect(part.Name).to.equal("Kept")
			instanceMap:stop()
			source:Destroy()
		end
	end)

	it("should move known children into newly added parents without recreating them", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local child = Instance.new("Folder")
		child.Parent = root
		instanceMap:insert("ROOT", root)
		instanceMap:insert("CHILD", child)
		local patch = PatchSet.newEmpty()
		patch.added.NEW = {
			Id = "NEW",
			Parent = "ROOT",
			Name = "New",
			ClassName = "Folder",
			Properties = {},
			Children = { "CHILD" },
		}
		patch.updated = { { id = "CHILD", changedParent = "NEW", changedProperties = {} } }
		expect(PatchSet.isEmpty(applyPatch(instanceMap, patch))).to.equal(true)
		expect(instanceMap.fromIds.CHILD).to.equal(child)
		expect(child.Parent).to.equal(instanceMap.fromIds.NEW)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should move retained descendants before removing their old ancestor", function()
		for _, destinationId in { "DESTINATION", "MISSING" } do
			local instanceMap = InstanceMap.new()
			local oldParent = Instance.new("Folder")
			local destination = Instance.new("Folder")
			local child = Instance.new("Folder")
			child.Parent = oldParent
			instanceMap:insert("OLD", oldParent)
			instanceMap:insert("DESTINATION", destination)
			instanceMap:insert("CHILD", child)
			local patch = PatchSet.newEmpty()
			patch.removed = { "OLD" }
			patch.updated = { { id = "CHILD", changedParent = destinationId, changedProperties = {} } }
			local unapplied = applyPatch(instanceMap, patch)
			expect(instanceMap.fromIds.CHILD).to.equal(child)
			if destinationId == "DESTINATION" then
				expect(child.Parent).to.equal(destination)
				expect(instanceMap.fromIds.OLD).to.equal(nil)
				expect(PatchSet.isEmpty(unapplied)).to.equal(true)
			else
				expect(child.Parent).to.equal(oldParent)
				expect(instanceMap.fromIds.OLD).to.equal(oldParent)
				expect(unapplied.removed[1]).to.equal("OLD")
			end
			instanceMap:stop()
			oldParent:Destroy()
			destination:Destroy()
		end
	end)

	it("should retry ancestry inversions after their destination moves out", function()
		local instanceMap = InstanceMap.new()
		local root = Instance.new("Folder")
		local parent = Instance.new("Folder")
		parent.Parent = root
		local child = Instance.new("Folder")
		child.Parent = parent
		instanceMap:insert("ROOT", root)
		instanceMap:insert("PARENT", parent)
		instanceMap:insert("CHILD", child)
		local patch = PatchSet.newEmpty()
		patch.updated = {
			{ id = "PARENT", changedParent = "CHILD", changedProperties = {} },
			{ id = "CHILD", changedParent = "ROOT", changedProperties = {} },
		}
		expect(PatchSet.isEmpty(applyPatch(instanceMap, patch))).to.equal(true)
		expect(parent.Parent).to.equal(child)
		expect(child.Parent).to.equal(root)
		instanceMap:stop()
		root:Destroy()
	end)

	it("should clear a reference when the server sends a null ref", function()
		local target = Instance.new("Folder")
		local pointer = Instance.new("ObjectValue")
		pointer.Value = target
		local instanceMap = InstanceMap.new()
		instanceMap:insert("POINTER", pointer)
		instanceMap:insert("TARGET", target)

		local unapplied = applyPatch(instanceMap, {
			removed = {},
			added = {},
			updated = {
				{
					id = "POINTER",
					changedProperties = {
						Value = { Ref = "00000000000000000000000000000000" },
					},
				},
			},
		})

		assert(PatchSet.isEmpty(unapplied), "expected the null ref to apply")
		expect(pointer.Value).to.equal(nil)
		pointer:Destroy()
		target:Destroy()
	end)

	local tempContainer = Instance.new("Folder")
	local function wasRemoved(instance)
		-- If an instance was destroyed, its parent property is locked.
		-- If an instance was removed, its parent property is nil.
		-- We need to ensure we only remove, so that ChangeHistoryService can still Undo.

		local isParentUnlocked = pcall(function()
			local oldParent = instance.Parent
			instance.Parent = tempContainer
			instance.Parent = oldParent
		end)

		return instance.Parent == nil and isParentUnlocked
	end

	beforeEach(function()
		container:ClearAllChildren()
	end)

	afterAll(function()
		container:Destroy()
		tempContainer:Destroy()
	end)

	it("should return an empty patch if given an empty patch", function()
		local patch = applyPatch(InstanceMap.new(), PatchSet.newEmpty())
		assert(PatchSet.isEmpty(patch), "expected remaining patch to be empty")
	end)

	it("should remove instances listed for remove", function()
		local root = Instance.new("Folder")
		root.Name = "ROOT"
		root.Parent = container

		local child = Instance.new("Folder")
		child.Name = "Child"
		child.Parent = root

		local instanceMap = InstanceMap.new()
		instanceMap:insert("ROOT", root)
		instanceMap:insert("CHILD", child)

		local patch = PatchSet.newEmpty()
		table.insert(patch.removed, child)

		local unapplied = applyPatch(instanceMap, patch)
		assert(PatchSet.isEmpty(unapplied), "expected remaining patch to be empty")

		assert(not wasRemoved(root), "expected root to be left alone")
		assert(wasRemoved(child), "expected child to be removed")

		instanceMap:stop()
	end)

	it("should remove IDs listed for remove", function()
		local root = Instance.new("Folder")
		root.Name = "ROOT"
		root.Parent = container

		local child = Instance.new("Folder")
		child.Name = "Child"
		child.Parent = root

		local instanceMap = InstanceMap.new()
		instanceMap:insert("ROOT", root)
		instanceMap:insert("CHILD", child)

		local patch = PatchSet.newEmpty()
		table.insert(patch.removed, "CHILD")

		local unapplied = applyPatch(instanceMap, patch)
		assert(PatchSet.isEmpty(unapplied), "expected remaining patch to be empty")
		expect(instanceMap:size()).to.equal(1)

		assert(not wasRemoved(root), "expected root to be left alone")
		assert(wasRemoved(child), "expected child to be removed")

		instanceMap:stop()
	end)

	it("should add instances to the DOM", function()
		-- Many of the details of this functionality are instead covered by
		-- tests on reify, not here.

		local root = Instance.new("Folder")
		root.Name = "ROOT"
		root.Parent = container

		local instanceMap = InstanceMap.new()
		instanceMap:insert("ROOT", root)

		local patch = PatchSet.newEmpty()
		patch.added["CHILD"] = {
			Id = "CHILD",
			ClassName = "Model",
			Name = "Child",
			Parent = "ROOT",
			Children = { "GRANDCHILD" },
			Properties = {},
		}

		patch.added["GRANDCHILD"] = {
			Id = "GRANDCHILD",
			ClassName = "Part",
			Name = "Grandchild",
			Parent = "CHILD",
			Children = {},
			Properties = {},
		}

		local unapplied = applyPatch(instanceMap, patch)
		assert(PatchSet.isEmpty(unapplied), "expected remaining patch to be empty")
		expect(instanceMap:size()).to.equal(3)

		local child = root:FindFirstChild("Child")
		expect(child).to.be.ok()
		expect(child.ClassName).to.equal("Model")
		expect(child).to.equal(instanceMap.fromIds["CHILD"])

		local grandchild = child:FindFirstChild("Grandchild")
		expect(grandchild).to.be.ok()
		expect(grandchild.ClassName).to.equal("Part")
		expect(grandchild).to.equal(instanceMap.fromIds["GRANDCHILD"])
	end)

	it("should return unapplied additions when instances cannot be created", function()
		local root = Instance.new("Folder")
		root.Name = "ROOT"
		root.Parent = container

		local instanceMap = InstanceMap.new()
		instanceMap:insert("ROOT", root)

		local patch = PatchSet.newEmpty()
		patch.added["OOPSIE"] = {
			Id = "OOPSIE",
			-- Hopefully Roblox never makes an instance with this ClassName.
			ClassName = "UH OH",
			Name = "FUBAR",
			Parent = "ROOT",
			Children = {},
			Properties = {},
		}

		local unapplied = applyPatch(instanceMap, patch)
		expect(unapplied.added["OOPSIE"]).to.equal(patch.added["OOPSIE"])
		expect(instanceMap:size()).to.equal(1)
		expect(#root:GetChildren()).to.equal(0)
	end)

	it("should apply property changes to instances", function()
		local value = Instance.new("StringValue")
		value.Value = "HELLO"

		local instanceMap = InstanceMap.new()
		instanceMap:insert("VALUE", value)

		local patch = PatchSet.newEmpty()
		table.insert(patch.updated, {
			id = "VALUE",
			changedProperties = {
				Value = {
					String = "WORLD",
				},
			},
		})

		local unapplied = applyPatch(instanceMap, patch)
		assert(PatchSet.isEmpty(unapplied), "expected remaining patch to be empty")
		expect(value.Value).to.equal("WORLD")
	end)

	it("should recreate instances when changedClassName is set, preserving children", function()
		local root = Instance.new("Folder")
		root.Name = "Initial Root Name"
		root.Parent = container

		local child = Instance.new("Folder")
		child.Name = "Child"
		child.Parent = root

		local instanceMap = InstanceMap.new()
		instanceMap:insert("ROOT", root)
		instanceMap:insert("CHILD", child)

		local patch = PatchSet.newEmpty()
		table.insert(patch.updated, {
			id = "ROOT",
			changedName = "Updated Root Name",
			changedClassName = "StringValue",
			changedProperties = {
				Value = {
					String = "I am Root",
				},
			},
		})

		local unapplied = applyPatch(instanceMap, patch)
		assert(PatchSet.isEmpty(unapplied), "expected remaining patch to be empty")

		local newRoot = instanceMap.fromIds["ROOT"]
		assert(newRoot ~= root, "expected instance to be recreated")
		expect(newRoot.ClassName).to.equal("StringValue")
		expect(newRoot.Name).to.equal("Updated Root Name")
		expect(newRoot.Value).to.equal("I am Root")

		local newChild = newRoot:FindFirstChild("Child")
		assert(newChild ~= nil, "expected child to be present")
		assert(newChild == child, "expected child to be preserved")
	end)
end
