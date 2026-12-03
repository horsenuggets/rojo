return function()
	local Plugin = script.Parent
	local InstanceMap = require(Plugin.InstanceMap)
	local PatchSet = require(Plugin.PatchSet)
	local PatchTree = require(Plugin.PatchTree)
	local Timer = require(Plugin.Timer)
	local ForwardSyncPolicy = require(Plugin.ForwardSyncPolicy)
	local ServeSession = require(Plugin.ServeSession)
	local RbxDom = require(Plugin.Parent.Packages.RbxDom)
	local DisplayValue = require(Plugin.App.Components.PatchVisualizer.DisplayValue)
	local Theme = require(Plugin.App.Theme)
	local originalThemeWith, displayEnvironment, originalToString
	local originalDescriptor
	local createSourceSetter = require(Plugin.Reconciler.setSource)

	local maps, instances
	local environment, originalOs, originalTask

	beforeEach(function()
		maps, instances = {}, {}
		originalDescriptor = RbxDom.findCanonicalPropertyDescriptor
		originalThemeWith = Theme.with
		displayEnvironment = getfenv(DisplayValue)
		originalToString = displayEnvironment.tostring
		environment = getfenv(PatchTree.build)
		originalOs, originalTask = environment.os, environment.task
	end)

	afterEach(function()
		RbxDom.findCanonicalPropertyDescriptor = originalDescriptor
		Theme.with = originalThemeWith
		displayEnvironment.tostring = originalToString
		environment.os, environment.task = originalOs, originalTask
		for _, map in maps do
			map:stop()
		end
		for _, instance in instances do
			instance:Destroy()
		end
	end)

	-- All functions in the module share this environment, including the private yield
	-- helper. Override only its clock and scheduler, never copy protected native globals.
	local function controlClock(boundary)
		local time, waits = 0, 0
		environment.os = setmetatable({
			clock = function()
				time += 0.1
				return time
			end,
		}, { __index = originalOs })
		environment.task = setmetatable({
			wait = function()
				waits += 1
				local entries = Timer._entries[coroutine.running()]
				for _, entry in entries or {} do
					expect(entry.Profiled).to.equal(false)
				end
				if waits == boundary or (type(boundary) == "function" and boundary(waits)) then
					coroutine.yield("building")
				end
			end,
		}, { __index = originalTask })
	end

	local function resume(thread)
		local success, result = coroutine.resume(thread)
		assert(success, result)
		return result
	end

	local function fixture()
		local source = createSourceSetter({
			ConnectChanged = function()
				return { Disconnect = function() end }
			end,
			GetEditorSource = function()
				return "return true"
			end,
			Spawn = function()
				error("No Source writes should be scheduled.")
			end,
			UpdateSourceAsync = function()
				error("No Source writes should be invoked.")
			end,
		})
		local function newMap()
			local map = InstanceMap.new(nil, nil, source)
			table.insert(maps, map)
			return map
		end
		local parent = Instance.new("Folder")
		parent.Name = "Unknown ancestor"
		table.insert(instances, parent)
		local leaf = Instance.new("ModuleScript")
		leaf.Name = "Removed script"
		leaf.Parent = parent
		local old = newMap()
		old:insert("SCRIPT", leaf)
		return old, newMap, parent, leaf
	end

	local function protectedGuard()
		local root = Instance.new("Folder")
		local private = Instance.new("Folder")
		private.Parent = root
		table.insert(instances, root)
		local policy = ForwardSyncPolicy.new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		-- A discovered exclusion remains private even after moving or renaming it.
		policy.ExcludedRoots[private] = true
		private.Name = "Renamed exclusion"
		local preview = { Changed = false, RemovedParents = {} }
		local session = setmetatable({ __forwardSyncPolicy = policy, __forwardPreview = preview }, ServeSession)
		return session:__patchTreeGuard(preview), private, preview
	end

	for _, drift in { false, true } do
		it(`should guard updated Source reads after an ancestry yield with drift {drift}`, function()
			local map, _, parent, leaf = fixture()
			map:insert("PARENT", parent)
			local guard, private = protectedGuard()
			local reads, hiddenReads = 0, 0
			RbxDom.findCanonicalPropertyDescriptor = function(className, property)
				if property ~= "Source" then
					return originalDescriptor(className, property)
				end
				return {
					scriptability = "Read",
					read = function(_, instance)
						reads += 1
						if instance:IsDescendantOf(private) then
							hiddenReads += 1
						end
						return true, "Current editor text"
					end,
				}
			end
			local patch = PatchSet.newEmpty()
			table.insert(patch.updated, { id = "SCRIPT", changedProperties = { Source = { String = "Incoming" } } })
			controlClock(2)
			local success, tree
			local thread = coroutine.create(function()
				success, tree = pcall(PatchTree.build, patch, map, { "Property", "Current", "Incoming" }, nil, guard)
			end)
			expect(resume(thread)).to.equal("building")
			if drift then
				leaf.Parent = private
			end
			resume(thread)
			expect(coroutine.status(thread)).to.equal("dead")
			expect(success).to.equal(not drift)
			expect(hiddenReads).to.equal(0)
			expect(reads).to.equal(if drift then 0 else 1)
			if not drift then
				expect(tree:getNode("SCRIPT").changeList[2][2]).to.equal("Current editor text")
			end
			expect(Timer._entries[thread]).to.equal(nil)
		end)
	end

	for _, path in { "build", "metadata fallback" } do
		it(`should not read or map an untracked removal ancestor moved during the {path} yield`, function()
			local map, _, parent, leaf = fixture()
			map:stop()
			local guard, private = protectedGuard()
			local patch = PatchSet.newEmpty()
			table.insert(patch.removed, leaf)
			local inserts = 0
			map.insert = function()
				inserts += 1
			end
			controlClock(2)
			local success
			local thread = coroutine.create(function()
				success = pcall(function()
					if path == "build" then
						return PatchTree.build(patch, map, nil, nil, guard)
					end
					return PatchTree.updateMetadata(nil, patch, map, PatchSet.newEmpty(), nil, guard)
				end)
			end)
			expect(resume(thread)).to.equal("building")
			expect(inserts).to.equal(0)
			parent.Parent = private
			resume(thread)
			expect(coroutine.status(thread)).to.equal("dead")
			expect(success).to.equal(false)
			expect(inserts).to.equal(0)
			expect(next(map.fromIds)).to.equal(nil)
			expect(next(map.fromInstances)).to.equal(nil)
			expect(Timer._entries[thread]).to.equal(nil)
		end)
	end

	it("should discard staged mappings when an earlier removal becomes private during a later branch", function()
		local map, _, parent, leaf = fixture()
		map:stop()
		local guard, private = protectedGuard()
		local later = Instance.new("Folder")
		table.insert(instances, later)
		local patch = PatchSet.newEmpty()
		patch.removed = { leaf, later }
		controlClock(3)
		local success
		local thread = coroutine.create(function()
			success = pcall(PatchTree.build, patch, map, nil, nil, guard)
		end)
		expect(resume(thread)).to.equal("building")
		expect(next(map.fromIds)).to.equal(nil)
		parent.Parent = private
		resume(thread)
		expect(success).to.equal(false)
		expect(next(map.fromIds)).to.equal(nil)
		expect(next(map.fromInstances)).to.equal(nil)
		expect(Timer._entries[thread]).to.equal(nil)
	end)

	for _, valueKind in { "incoming reference", "current reference" } do
		it(`should refuse a protected {valueKind} rather than retain its identity in the tree`, function()
			local map, _, parent, leaf = fixture()
			map:insert("PARENT", parent)
			local guard, private = protectedGuard()
			local reference = Instance.new("Folder")
			reference.Parent = private
			-- Use a plain lookup for a previously captured identity without observing it.
			map.fromIds.REFERENCE = reference
			RbxDom.findCanonicalPropertyDescriptor = function()
				return {
					scriptability = "Read",
					read = function()
						return true, reference
					end,
				}
			end
			local patch = PatchSet.newEmpty()
			table.insert(patch.updated, {
				id = "SCRIPT",
				changedProperties = {
					Value = if valueKind == "incoming reference" then { Ref = "REFERENCE" } else { String = "Public" },
				},
			})
			expect(function()
				PatchTree.build(patch, map, nil, nil, guard)
			end).to.throw()
			expect(leaf.Parent).to.equal(parent)
			expect(Timer._entries[coroutine.running()]).to.equal(nil)
		end)
	end

	local function display(value)
		-- Exercise the real deferred formatter without mounting a Studio UI.
		Theme.with = function(callback)
			return callback({
				Font = {},
				TextSize = { Body = 14 },
				BorderedContainer = { BorderColor = Color3.new() },
			})
		end
		return DisplayValue({ value = value, transparency = 0, textColor = Color3.new() })
	end

	for _, location in { "current", "incoming", "added", "metadata fallback" } do
		it(`should freeze a public {location} referent before delayed display after a private move`, function()
			local map, _, parent = fixture()
			map:insert("PARENT", parent)
			local guard, private = protectedGuard()
			local referent = Instance.new("Folder")
			referent.Name = "Public referent"
			table.insert(instances, referent)
			map:insert("REFERENCE", referent)
			RbxDom.findCanonicalPropertyDescriptor = function()
				return {
					read = function()
						return true, if location == "current" then referent else "Before"
					end,
				}
			end
			local patch = PatchSet.newEmpty()
			local incoming = if location == "current" then { String = "After" } else { Ref = "REFERENCE" }
			if location == "added" then
				patch.added.NEW =
					{ Id = "NEW", ClassName = "ObjectValue", Name = "Added", Properties = { Value = incoming } }
			else
				table.insert(patch.updated, { id = "SCRIPT", changedProperties = { Value = incoming } })
			end
			local tree = if location == "metadata fallback"
				then PatchTree.updateMetadata(nil, patch, map, PatchSet.newEmpty(), nil, guard)
				else PatchTree.build(patch, map, { "Property", "Current", "Incoming" }, nil, guard)
			local row = tree:getNode(if location == "added" then "NEW" else "SCRIPT").changeList[2]
			local value = row[if location == "current" then 2 else 3]
			referent.Parent = private
			referent.Name = "Private renamed referent"
			local liveFormats = 0
			displayEnvironment.tostring = function(item)
				if typeof(item) == "Instance" then
					liveFormats += 1
					error("Deferred display must not stringify live Instances.")
				end
				return originalToString(item)
			end
			expect(display(value).props.Text).to.equal("Public referent")
			expect(liveFormats).to.equal(0)
			expect(table.isfrozen(value)).to.equal(true)
		end)
	end

	it("should snapshot nested reference values and keys without retaining table metamethods", function()
		local map, _, parent = fixture()
		map:insert("PARENT", parent)
		local guard, private = protectedGuard()
		local referent = Instance.new("Folder")
		referent.Name = "Public key"
		table.insert(instances, referent)
		local metamethods = 0
		local nested = setmetatable({ [referent] = { referent } }, {
			__tostring = function()
				metamethods += 1
				return tostring(referent)
			end,
			__iter = function()
				metamethods += 1
				error("Display snapshots must use raw iteration.")
			end,
		})
		local current = { nested, "Primitive", false, Color3.new(1, 0, 0) }
		RbxDom.findCanonicalPropertyDescriptor = function()
			return {
				read = function()
					return true, current
				end,
			}
		end
		local patch = PatchSet.newEmpty()
		table.insert(patch.updated, { id = "SCRIPT", changedProperties = { Value = { String = "After" } } })
		local tree = PatchTree.build(patch, map, { "Property", "Current", "Incoming" }, nil, guard)
		local captured = tree:getNode("SCRIPT").changeList[2][2]
		referent.Parent = private
		referent.Name = "Private key"
		current[2] = "Later edit"
		local key, array = next(captured[1])
		expect(typeof(key)).to.equal("table")
		expect(tostring(key)).to.equal("Public key")
		expect(display(array).props.Text).to.equal("{ Public key }")
		expect(captured[2]).to.equal("Primitive")
		expect(captured[3]).to.equal(false)
		expect(typeof(captured[4])).to.equal("Color3")
		expect(display(captured[4]).elements.Blot.props.BackgroundColor3).to.equal(current[4])
		expect(table.isfrozen(captured)).to.equal(true)
		expect(table.isfrozen(captured[1])).to.equal(true)
		expect(table.isfrozen(array)).to.equal(true)
		expect(getmetatable(captured[1])).to.equal(nil)
		expect(metamethods).to.equal(0)
	end)

	it("should refuse a protected referent hidden in a nested table key", function()
		local map, _, parent = fixture()
		map:insert("PARENT", parent)
		local guard, private = protectedGuard()
		local reference = Instance.new("Folder")
		reference.Parent = private
		RbxDom.findCanonicalPropertyDescriptor = function()
			return {
				read = function()
					return true, { [{ reference }] = "Value" }
				end,
			}
		end
		local patch = PatchSet.newEmpty()
		table.insert(patch.updated, { id = "SCRIPT", changedProperties = { Value = { String = "After" } } })
		expect(function()
			PatchTree.build(patch, map, nil, nil, guard)
		end).to.throw()
		expect(Timer._entries[coroutine.running()]).to.equal(nil)
	end)

	for _, invalidation in { "private referent", "stale preview" } do
		it(`should reject the whole snapshot after a yield with a {invalidation}`, function()
			local map, _, parent = fixture()
			map:insert("PARENT", parent)
			local guard, private, preview = protectedGuard()
			local reference = Instance.new("Folder")
			table.insert(instances, reference)
			RbxDom.findCanonicalPropertyDescriptor = function()
				return {
					read = function()
						return true, reference
					end,
				}
			end
			local checks, paused = 0, false
			local function capturedGuard(item)
				guard(item)
				if item == reference then
					checks += 1
				end
			end
			controlClock(function()
				if checks >= 3 and not paused then
					paused = true
					return true
				end
				return false
			end)
			local patch = PatchSet.newEmpty()
			table.insert(patch.updated, { id = "SCRIPT", changedProperties = { Value = { String = "After" } } })
			local success, tree
			local thread = coroutine.create(function()
				success, tree = pcall(PatchTree.build, patch, map, nil, nil, capturedGuard)
			end)
			expect(resume(thread)).to.equal("building")
			if invalidation == "private referent" then
				reference.Parent = private
			else
				preview.Changed = true
			end
			resume(thread)
			expect(success).to.equal(false)
			expect(typeof(tree)).to.equal("string")
			expect(Timer._entries[thread]).to.equal(nil)
		end)
	end

	it("should refuse oversized display tables without returning partial data", function()
		local map, _, parent = fixture()
		map:insert("PARENT", parent)
		local guard = protectedGuard()
		RbxDom.findCanonicalPropertyDescriptor = function()
			return {
				read = function()
					return true, table.create(10001, false)
				end,
			}
		end
		local patch = PatchSet.newEmpty()
		table.insert(patch.updated, { id = "SCRIPT", changedProperties = { Value = { String = "After" } } })
		expect(function()
			PatchTree.build(patch, map, nil, nil, guard)
		end).to.throw()
		expect(Timer._entries[coroutine.running()]).to.equal(nil)
	end)

	it("should preserve ordinary live reference display and primitive visualizations", function()
		local map, _, parent = fixture()
		map:insert("PARENT", parent)
		local reference = Instance.new("Folder")
		reference.Name = "Ordinary referent"
		table.insert(instances, reference)
		RbxDom.findCanonicalPropertyDescriptor = function()
			return {
				read = function()
					return true, reference
				end,
			}
		end
		local patch = PatchSet.newEmpty()
		table.insert(patch.updated, { id = "SCRIPT", changedProperties = { Value = { String = "After" } } })
		local tree = PatchTree.build(patch, map, { "Property", "Current", "Incoming" })
		expect(tree:getNode("SCRIPT").changeList[2][2]).to.equal(reference)
		expect(display(reference).props.Text).to.equal("Ordinary referent")
		expect(display("Words\nmore").props.Text).to.equal('"Words more"')
		expect(display(false).props.Text).to.equal("false")
		expect(display({ "Words", 2 }).props.Text).to.equal('{ "Words", 2 }')
		local color = Color3.new(1, 0, 0)
		local fragment = display(color)
		expect(fragment.elements.Blot.props.BackgroundColor3).to.equal(color)
		expect(fragment.elements.Label.props.Text).to.equal("255, 0, 0")
	end)

	for _, phase in { "updated", "removed", "added" } do
		for _, boundary in { 1, 2 } do
			it(
				`should retire the real {phase} walk at yield {boundary} without stealing a replacement lease`,
				function()
					local old, newMap, parent, leaf = fixture()
					local patch = PatchSet.newEmpty()
					if phase == "updated" then
						old:insert("PARENT", parent)
						table.insert(patch.updated, { id = "SCRIPT", changedProperties = {}, changedName = "Changed" })
					elseif phase == "added" then
						old:insert("PARENT", parent)
						patch.added.NEW = {
							Id = "NEW",
							Parent = "PARENT",
							ClassName = "Folder",
							Name = "Added",
							Properties = {},
						}
					end
					-- Even after an updated/ancestry yield, a removed Instance can reinsert itself.
					table.insert(patch.removed, leaf)
					if phase == "added" then
						table.clear(patch.removed)
					end
					local current = true
					controlClock(boundary)
					local result
					local thread = coroutine.create(function()
						result = PatchTree.build(patch, old, nil, function()
							return current
						end)
					end)
					expect(resume(thread)).to.equal("building")
					current = false
					old:stop()
					local replacement = newMap()
					replacement:insert("NEW_SCRIPT", leaf)
					local lease = replacement.sourceConnections[leaf]
					resume(thread)
					expect(coroutine.status(thread)).to.equal("dead")
					expect(old:size()).to.equal(0)
					expect(next(old.instancesToSignal)).to.equal(nil)
					expect(next(old.sourceConnections)).to.equal(nil)
					expect(replacement.sourceConnections[leaf]).to.equal(lease)
					local revision, generation = replacement:getSourceRevision(leaf)
					expect(revision).to.equal(0)
					expect(generation).to.equal(lease.Generation)
					expect(result).to.equal(nil)
					expect(Timer._entries[thread]).to.equal(nil)
				end
			)
		end
	end

	for _, target in { "ancestor", "script" } do
		it(`should recheck ownership immediately before inserting the removed {target}`, function()
			local old, newMap, parent, leaf = fixture()
			old:stop()
			if target == "script" then
				leaf.Parent = nil
				table.insert(instances, leaf)
			end
			local replacement = newMap()
			replacement:insert("NEW_SCRIPT", leaf)
			local lease = replacement.sourceConnections[leaf]
			local current = true
			setmetatable(old.fromInstances, {
				__index = function(_, instance)
					if instance == (if target == "ancestor" then parent else leaf) then
						current = false
					end
					return nil
				end,
			})
			local patch = PatchSet.newEmpty()
			table.insert(patch.removed, leaf)
			local result = PatchTree.build(patch, old, nil, function()
				return current
			end)
			expect(old:size()).to.equal(0)
			expect(replacement:getSourceRevision(leaf)).to.equal(0)
			expect(replacement.sourceConnections[leaf]).to.equal(lease)
			expect(result).to.equal(nil)
			expect(Timer._entries[coroutine.running()]).to.equal(nil)
		end)
	end

	for _, guarded in { false, true } do
		it(
			`should preserve a healthy {if guarded then "guarded" else "three-argument"} build through yields`,
			function()
				local map, _, parent, leaf = fixture()
				local patch = PatchSet.newEmpty()
				table.insert(patch.removed, leaf)
				patch.added.NEW = { Id = "NEW", ClassName = "Folder", Name = "Added", Properties = {} }
				local headers = { "Property", "Old", "New" }
				controlClock(1)
				local tree
				local thread = coroutine.create(function()
					if guarded then
						tree = PatchTree.build(patch, map, headers, function()
							return true
						end)
					else
						tree = PatchTree.build(patch, map, headers)
					end
				end)
				expect(resume(thread)).to.equal("building")
				resume(thread)
				expect(tree:getCount()).to.equal(3)
				expect(tree:getNode("SCRIPT").patchType).to.equal("Remove")
				expect(tree:getNode("NEW").patchType).to.equal("Add")
				expect(map.fromInstances[parent] ~= nil).to.equal(true)
				expect(map:getSourceRevision(leaf)).to.equal(0)
				expect(Timer._entries[thread]).to.equal(nil)
			end
		)
	end

	it("should preserve edit headers and read-only patch data for a current build", function()
		local map, _, parent = fixture()
		map:insert("PARENT", parent)
		local change = table.freeze({
			id = "SCRIPT",
			changedName = "Incoming name",
			changedProperties = table.freeze({}),
		})
		local patch = table.freeze({
			added = table.freeze({}),
			removed = table.freeze({}),
			updated = table.freeze({ change }),
		})
		local headers = table.freeze({ "Property", "Current", "Incoming" })
		local tree = PatchTree.build(patch, map, headers, function()
			return true
		end)
		local node = tree:getNode("SCRIPT")
		expect(node.patchType).to.equal("Edit")
		expect(node.changeInfo.edits).to.equal(1)
		expect(node.changeList[1]).to.equal(headers)
		expect(node.changeList[2][2]).to.equal("Removed script")
		expect(node.changeList[2][3]).to.equal("Incoming name")
		expect(patch.updated[1]).to.equal(change)
		expect(Timer._entries[coroutine.running()]).to.equal(nil)
	end)

	local function details(node)
		local result = {}
		for index = 2, #node.changeList do
			local row = node.changeList[index]
			result[row[1]] = row
		end
		return result
	end

	it("should display current and destination ancestry for a parent-only update", function()
		local map, _, parent = fixture()
		map:insert("PARENT", parent)
		local destination = Instance.new("Folder")
		destination.Name = "Destination"
		table.insert(instances, destination)
		map:insert("DESTINATION", destination)
		local patch = PatchSet.newEmpty()
		table.insert(patch.updated, { id = "SCRIPT", changedProperties = {}, changedParent = "DESTINATION" })
		local tree = PatchTree.build(patch, map, { "Property", "Current", "Incoming" })
		local node = tree:getNode("SCRIPT")
		local rows = details(node)
		expect(node.changeInfo.edits).to.equal(1)
		expect(rows.Parent[2]).to.equal("Unknown ancestor")
		expect(rows.Parent[3]).to.equal("Destination")
		-- Deferred UI formatting must not need to inspect a live parent reference.
		destination.Name = "Later edit"
		expect(rows.Parent[3]).to.equal("Destination")
	end)

	it("should disclose old and new classes and destructive identity replacement for a class-only update", function()
		local map, _, parent = fixture()
		map:insert("PARENT", parent)
		local patch = PatchSet.newEmpty()
		local change = { id = "SCRIPT", changedProperties = {}, changedClassName = "Folder" }
		table.insert(patch.updated, change)
		local tree = PatchTree.build(patch, map, { "Property", "Current", "Incoming" })
		local node = tree:getNode("SCRIPT")
		local rows = details(node)
		expect(node.changeInfo.edits).to.equal(2)
		expect(rows.ClassName[2]).to.equal("ModuleScript")
		expect(rows.ClassName[3]).to.equal("Folder")
		expect(rows.Identity[3]).to.equal("Destructive replacement (new instance)")
		local failed = PatchTree.updateMetadata(tree, patch, map, patch)
		local failedRows = details(failed:getNode("SCRIPT"))
		expect(failedRows.ClassName[4].isWarning).to.equal(true)
		expect(failedRows.Identity[4].isWarning).to.equal(true)
		expect(failed:getNode("SCRIPT").changeInfo.failed).to.equal(2)
	end)

	it("should combine structural and scalar details with a destination inside added ancestry", function()
		local map, _, parent = fixture()
		map:insert("PARENT", parent)
		local patch = PatchSet.newEmpty()
		patch.added.NEW = { Id = "NEW", Parent = "PARENT", Name = "New", ClassName = "Folder", Properties = {} }
		patch.added.NESTED = { Id = "NESTED", Parent = "NEW", Name = "Nested", ClassName = "Folder", Properties = {} }
		table.insert(patch.updated, {
			id = "SCRIPT",
			changedParent = "NESTED",
			changedClassName = "Folder",
			changedName = "Renamed",
			changedProperties = { Archivable = { Bool = false } },
		})
		local tree = PatchTree.build(patch, map, { "Property", "Current", "Incoming" })
		local node = tree:getNode("SCRIPT")
		local rows = details(node)
		expect(node.changeInfo.edits).to.equal(5)
		expect(rows.Parent[2]).to.equal("Unknown ancestor")
		expect(rows.Parent[3]).to.equal("Unknown ancestor.New.Nested")
		expect(rows.ClassName[3]).to.equal("Folder")
		expect(rows.Identity[3]).to.equal("Destructive replacement (new instance)")
		expect(rows.Name[3]).to.equal("Renamed")
		expect(rows.Archivable[3]).to.equal(false)
		expect(tree:getNode("NESTED").patchType).to.equal("Add")
	end)

	it("should refuse a move destination that becomes private during path resolution", function()
		local map, _, parent, leaf = fixture()
		map:insert("PARENT", parent)
		local guard, private = protectedGuard()
		local destination = Instance.new("Folder")
		destination.Name = "Destination"
		table.insert(instances, destination)
		map:insert("DESTINATION", destination)
		local patch = PatchSet.newEmpty()
		table.insert(patch.updated, { id = "SCRIPT", changedProperties = {}, changedParent = "DESTINATION" })
		controlClock(4)
		local success, tree
		local thread = coroutine.create(function()
			success, tree = pcall(PatchTree.build, patch, map, nil, nil, guard)
		end)
		expect(resume(thread)).to.equal("building")
		destination.Parent = private
		resume(thread)
		expect(success).to.equal(false)
		expect(typeof(tree)).to.equal("string")
		expect(leaf.Parent).to.equal(parent)
		expect(Timer._entries[thread]).to.equal(nil)
	end)

	it("should reject a retired empty build and preserve a current empty build", function()
		local map = fixture()
		local patch = PatchSet.newEmpty()
		expect(PatchTree.build(patch, map, nil, function()
			return false
		end)).to.equal(nil)
		expect(PatchTree.build(patch, map):getCount()).to.equal(0)
		expect(Timer._entries[coroutine.running()]).to.equal(nil)
	end)
end
