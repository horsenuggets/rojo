--[[

ForwardSyncPolicy.spec

Checks the protected boundary with sentinels that refuse all access beyond direct
identity, plus initial and incremental filesystem conflicts.

--]]

return function()
	const Policy = require("./ForwardSyncPolicy")
	const InstanceMap = require("./InstanceMap")
	const hydrate = require("./Reconciler/hydrate")
	const diff = require("./Reconciler/diff")

	const function info()
		return {
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = {
				excludedChildren = { { service = "ServerStorage", child = "Private" } },
				requireInitialConfirmation = true,
			},
		}
	end

	const function fixture()
		const root = { Name = "Root", ClassName = "DataModel" }
		const storage = { Name = "ServerStorage", ClassName = "ServerStorage", Parent = root }
		const archive = { Name = "OldArchive", ClassName = "Folder", Parent = storage, Archivable = true }
		const children = { [root] = { storage }, [storage] = {}, [archive] = {} }
		for _, node in { root, storage, archive } do
			node.GetChildren = function(self)
				return children[self]
			end
			node.IsA = function(self, className)
				return self.ClassName == className
			end
		end
		local privateReads = 0
		const function isDescendantOf(instance, ancestor)
			local current = instance.Parent
			while current ~= nil do
				if current == ancestor then
					return true
				end
				current = current.Parent
			end
			return false
		end
		const function private()
			return setmetatable({ Name = "Private", Parent = storage, IsDescendantOf = isDescendantOf }, {
				__index = function(_, key)
					privateReads += 1
					error(`The protected sentinel must not expose "{tostring(key)}".`, 0)
				end,
			})
		end
		const first, second = private(), private()
		children[storage] = { first, archive, second }
		const map = { fromIds = {}, fromInstances = {}, forwardSyncPolicy = Policy.new(info(), root) }
		function map:insert(id, instance)
			self.fromIds[id] = instance
			self.fromInstances[instance] = id
		end
		const virtual = {
			ROOT = { Name = "Root", ClassName = "DataModel", Children = { "STORAGE" }, Properties = {} },
			STORAGE = {
				Name = "ServerStorage",
				ClassName = "ServerStorage",
				Parent = "ROOT",
				Children = {},
				Properties = {},
			},
		}
		return root, storage, archive, first, second, map, virtual, function()
			return privateReads
		end
	end

	it("visits each existing destructive identity once with a work step per patch entry", function()
		const removed, replaced, unchanged = Instance.new("Folder"), Instance.new("Folder"), Instance.new("Folder")
		const map = { fromIds = { REMOVED = removed, REPLACED = replaced, ALIAS = replaced, UNCHANGED = unchanged } }
		const patch = {
			removed = { "REMOVED", removed, "MISSING" },
			updated = {
				{ id = "REMOVED", changedClassName = "Model" },
				{ id = "REPLACED", changedClassName = "Model" },
				{ id = "ALIAS", changedClassName = "Model" },
				{ id = "MISSING", changedClassName = "Model" },
				{ id = "UNCHANGED", changedName = "Renamed" },
			},
		}
		const targets = {}
		local steps = 0
		Policy.visitDestructiveTargets(patch, map, function()
			steps += 1
		end, function(instance)
			table.insert(targets, instance)
		end)
		expect(steps).to.equal(#patch.removed + #patch.updated)
		expect(#targets).to.equal(2)
		expect(targets[1]).to.equal(removed)
		expect(targets[2]).to.equal(replaced)
		local visitedAfterCancellation = false
		expect(function()
			Policy.visitDestructiveTargets(patch, map, function()
				error("Cancelled at a bounded work step.")
			end, function()
				visitedAfterCancellation = true
			end)
		end).to.throw()
		expect(visitedAfterCancellation).to.equal(false)
		removed:Destroy()
		replaced:Destroy()
		unchanged:Destroy()
	end)

	it("retains exact numeric, composite, attribute and reference removal evidence", function()
		expect(Policy.removalValuesEqual(0, -1 / math.huge)).to.equal(false)
		expect(Policy.removalValuesEqual({ Score = 0 }, { Score = -1 / math.huge })).to.equal(false)
		expect(Policy.removalValuesEqual(0 / 0, 0 / 0)).to.equal(true)
		expect(Policy.removalValuesEqual(Vector3.new(0 / 0, 2, 3), Vector3.new(0 / 0, 2, 3))).to.equal(true)
		expect(Policy.removalValuesEqual(Color3.new(0.5, 0, 0), Color3.new(0.50001, 0, 0))).to.equal(false)
		expect(Policy.removalValuesEqual(NumberSequence.new(0.5), NumberSequence.new(0.5))).to.equal(true)
		expect(Policy.removalValuesEqual(NumberSequence.new(0.5), NumberSequence.new(0.50001))).to.equal(false)
		const first, second = Instance.new("Folder"), Instance.new("Folder")
		expect(Policy.removalValuesEqual(first, first)).to.equal(true)
		expect(Policy.removalValuesEqual(first, second)).to.equal(false)
		first:Destroy()
		second:Destroy()
	end)

	it("predicts only the requested field for uncoupled writes and retains attribute input independently", function()
		const instance = {
			IsA = function()
				return false
			end,
		}
		const previous = table.freeze({ Name = "Reviewed", Attributes = table.freeze({ Reviewed = true }) })
		const requested = { Authored = true }
		const effects = Policy.removalWriteEffects(instance, "Attributes", requested, previous)
		requested.LocalEdit = true
		expect(effects.Attributes[1].Authored).to.equal(true)
		expect(effects.Attributes[1].LocalEdit).to.equal(nil)
		expect(effects.Name).to.equal(nil)
		expect(previous.Attributes.Reviewed).to.equal(true)
		expect(Policy.removalWriteEffects(instance, "Parent", nil, previous).Parent ~= nil).to.equal(true)
	end)

	it("captures inherited canonical properties without recapturing references or hidden state", function()
		const root = Instance.new("Folder")
		const part = Instance.new("Part")
		part.Parent = root
		const policy = Policy.new(info(), root)
		const snapshot = Policy.captureRemoval(policy, part)
		expect(snapshot.Values.Parent).to.equal(root)
		expect(snapshot.Values.Color).to.equal(part.Color)
		expect(snapshot.Values.Attributes ~= nil).to.equal(true)
		expect(Policy.canonicalRemovalProperty(part, "Color3uint8")).to.equal("Color")
		expect(table.find(snapshot.Properties, "Color3uint8")).to.equal(nil)
		expect(#snapshot.Unavailable > 0).to.equal(true)
		expect(function()
			Policy.captureRemoval(nil, { ClassName = "ClassMissingFromReflection" })
		end).to.throw()
		const unreadable = setmetatable({ ClassName = "Part" }, {
			__index = function()
				error("A reflected getter is unavailable.")
			end,
		})
		const readable, problem = pcall(Policy.readRemovalProperty, nil, unreadable, "Color")
		expect(readable).to.equal(false)
		expect(tostring(problem):find('could not read "Color"', 1, true) ~= nil).to.equal(true)
		root:Destroy()
	end)

	it("guards each reflected read after collection yields into a protected ancestor", function()
		const root = Instance.new("Folder")
		const storage = Instance.new("Folder")
		storage.Name = "ServerStorage"
		storage.Parent = root
		const private = Instance.new("Folder")
		private.Name = "Private"
		private.Parent = storage
		const source = Instance.new("ModuleScript")
		source.Parent = storage
		const policy = Policy.new(info(), root)
		expect(function()
			Policy.captureRemoval(policy, source, function()
				source.Parent = private
			end)
		end).to.throw()
		root:Destroy()
	end)

	it("rejects missing, malformed and incompatible protected policies", function()
		expect(function()
			Policy.validateInfo({ protocolVersion = 18 })
		end).to.throw()
		const incompatible = info()
		incompatible.protocolVersion = 13
		expect(function()
			Policy.validateInfo(incompatible)
		end).to.throw()
		const writable = info()
		writable.syncDirection = "bidirectional"
		expect(function()
			Policy.validateInfo(writable)
		end).to.throw()
		for _, child in { "", ".", "..", "Private/Child", "Private\\Child", " Private", "Private\000Child" } do
			const malformed = info()
			malformed.forwardSyncPolicy.excludedChildren[1].child = child
			expect(function()
				Policy.validateInfo(malformed)
			end).to.throw()
		end
		const sparse = info()
		sparse.forwardSyncPolicy.excludedChildren[3] = { service = "ServerStorage", child = "Other" }
		expect(function()
			Policy.validateInfo(sparse)
		end).to.throw()
	end)

	it("copies and freezes the negotiated policy independently of response mutation", function()
		const response = info()
		const policy = Policy.validateInfo(response)
		response.forwardSyncPolicy.excludedChildren[1].child = "Other"
		expect(policy.excludedChildren[1].child).to.equal("Private")
		expect(table.isfrozen(policy)).to.equal(true)
		expect(table.isfrozen(policy.excludedChildren[1])).to.equal(true)
	end)

	it("skips every protected duplicate before hydration and diff while removing public archives", function()
		const root, _, archive, first, second, map, virtual = fixture()
		hydrate(map, virtual, "ROOT", root)
		expect(map.fromInstances[first]).to.equal(nil)
		expect(map.fromInstances[second]).to.equal(nil)
		const success, patch = diff(map, virtual, "ROOT")
		expect(success).to.equal(true)
		expect(#patch.removed).to.equal(1)
		expect(patch.removed[1]).to.equal(archive)
	end)

	it("authorizes a retained child's actual ancestry before destination name classification", function()
		const root, storage, retained, private, _, map, _, privateReads = fixture()
		const policy = map.forwardSyncPolicy
		Policy.excludesChild(policy, storage, private)
		local payloadReads = 0
		retained.Name = nil
		setmetatable(retained, {
			__index = function(_, key)
				if key == "Name" then
					payloadReads += 1
					return "OldArchive"
				end
				return nil
			end,
		})
		retained.Parent = private
		const completed = pcall(Policy.excludesChild, policy, storage, retained)
		expect(completed).to.equal(false)
		expect(payloadReads).to.equal(0)
		expect(Policy.excludesChild(policy, private, retained)).to.equal(true)
		expect(privateReads()).to.equal(0)

		const prospective = { Name = "Allowed", Parent = root }
		Policy.validateAssignment(policy, prospective, "Parent", storage, function() end)
		expect(prospective.Parent).to.equal(root)
		expect(Policy.excludesChild(policy, storage, prospective)).to.equal(false)
		local checked = false
		expect(function()
			Policy.excludesChild(policy, storage, prospective, function()
				checked = true
				error("The original access check refused classification.")
			end)
		end).to.throw()
		expect(checked).to.equal(true)
	end)

	it("registers sticky protection only for an observed excluded parent-child relationship", function()
		const root, storage, _, _, _, map = fixture()
		const policy = map.forwardSyncPolicy
		const public = { Name = "Private", Parent = root }
		expect(function()
			Policy.validateAssignment(policy, public, "Parent", storage)
		end).to.throw()
		expect(public.Parent).to.equal(root)
		expect(Policy.excludesInstance(policy, public)).to.equal(false)
		expect(Policy.excludesChild(policy, storage, public)).to.equal(true)
		expect(Policy.excludesInstance(policy, public)).to.equal(false)
		public.Name = "Allowed"
		Policy.validateAssignment(policy, public, "Parent", storage)
		expect(Policy.excludesInstance(policy, public)).to.equal(false)
		public.Name = "Private"
		public.Parent = storage
		expect(Policy.excludesChild(policy, storage, public)).to.equal(true)
		public.Parent = root
		public.Name = "Allowed"
		expect(Policy.excludesInstance(policy, public)).to.equal(true)
	end)

	it("reauthorizes retained live service candidates after cooperative steps", function()
		const root, storage, retained, private, _, map, virtual, privateReads = fixture()
		const policy = map.forwardSyncPolicy
		Policy.excludesChild(policy, storage, private)
		local armed, moved = false, false
		local payloadReads = 0
		retained.Parent = root
		retained.Name = nil
		retained.ClassName = nil
		setmetatable(retained, {
			__index = function(_, key)
				if key == "Name" or key == "ClassName" then
					if moved then
						payloadReads += 1
					end
					return if key == "Name" then "OldArchive" else "Folder"
				end
				return nil
			end,
		})
		root.GetChildren = function()
			armed = true
			return { retained, storage }
		end
		const completed = pcall(Policy.validateVirtual, policy, virtual, "ROOT", function()
			if armed and not moved then
				retained.Parent = private
				moved = true
			end
		end)
		expect(moved).to.equal(true)
		expect(completed).to.equal(false)
		expect(payloadReads).to.equal(0)
		expect(privateReads()).to.equal(0)
	end)

	for _, boundary in
		{
			{ Walk = "hydrate", Children = true },
			{ Walk = "hydrate", Children = false },
			{ Walk = "diff", Children = true },
			{ Walk = "diff", Children = false },
			{ Walk = "ancestry", Children = false },
		}
	do
		it(`reauthorizes retained parents during {boundary.Walk} with live children {boundary.Children}`, function()
			const root, storage, retained, private, _, map, virtual, privateReads = fixture()
			const policy = map.forwardSyncPolicy
			Policy.excludesChild(policy, storage, private)
			local armed, moved = false, false
			local payloadReads, staleParentChecks = 0, 0
			retained.Name = nil
			retained.ClassName = nil
			setmetatable(retained, {
				__index = function(_, key)
					if key == "Name" or key == "ClassName" then
						if moved then
							payloadReads += 1
							error("A retained protected parent must not expose its payload.")
						end
						return if key == "Name" then "OldArchive" else "Folder"
					end
					return nil
				end,
			})
			const child = { Name = "Other", ClassName = "Folder", Parent = retained, Archivable = true }
			retained.GetChildren = function()
				if moved then
					payloadReads += 1
					error("A retained protected parent must not expose its children.")
				end
				armed = true
				return if boundary.Children then { child } else {}
			end
			virtual.STORAGE.Children = { "PUBLIC" }
			virtual.PUBLIC = {
				Name = "OldArchive",
				ClassName = "Folder",
				Parent = "STORAGE",
				Children = { "FIRST", "SECOND" },
				Properties = {},
			}
			for _, id in { "FIRST", "SECOND" } do
				virtual[id] = { Name = id, ClassName = "Folder", Parent = "PUBLIC", Children = {}, Properties = {} }
			end
			const function step()
				if armed and not moved then
					retained.Parent = private
					moved = true
				end
			end
			const originalExcludesChild = Policy.excludesChild
			Policy.excludesChild = function(currentPolicy, parent, candidate)
				if parent == retained and moved then
					staleParentChecks += 1
				end
				return originalExcludesChild(currentPolicy, parent, candidate)
			end
			const success, problem = pcall(function()
				const completed = pcall(function()
					if boundary.Walk == "hydrate" then
						hydrate(map, virtual, "ROOT", root, step)
					else
						map:insert("ROOT", root)
						map:insert("STORAGE", storage)
						map:insert("PUBLIC", retained)
						if boundary.Walk == "diff" then
							diff(map, virtual, "ROOT", step)
						else
							const added = setmetatable({ Name = "Incoming" }, {
								__index = function(_, key)
									if key == "Parent" then
										armed = true
										return "PUBLIC"
									end
									return nil
								end,
							})
							Policy.validatePatch(
								policy,
								{ added = { ADDED = added }, updated = {}, removed = {} },
								map,
								step
							)
						end
					end
				end)
				expect(moved).to.equal(true)
				expect(completed).to.equal(false)
				expect(payloadReads).to.equal(0)
				expect(staleParentChecks).to.equal(0)
				expect(privateReads()).to.equal(0)
			end)
			Policy.excludesChild = originalExcludesChild
			assert(success, problem)
		end)
	end

	it("rejects a conflicting virtual child before touching the real tree", function()
		const root, _, _, _, _, map, virtual = fixture()
		virtual.STORAGE.Children = { "PRIVATE" }
		virtual.PRIVATE = { Name = "Private", ClassName = "Folder", Parent = "STORAGE", Children = {}, Properties = {} }
		expect(function()
			hydrate(map, virtual, "ROOT", root)
		end).to.throw()
		expect(next(map.fromIds)).to.equal(nil)
	end)

	it("keeps the same child name outside the exact service boundary managed", function()
		const root, storage, _, first, _, map = fixture()
		const ordinary = { Name = "Private", Parent = { Name = "Other", Parent = root } }
		expect(Policy.excludesChild(map.forwardSyncPolicy, ordinary.Parent, ordinary)).to.equal(false)
		expect(Policy.excludesChild(map.forwardSyncPolicy, storage, first)).to.equal(true)
		first.Name = "MovedPrivate"
		first.Parent = ordinary.Parent
		expect(Policy.excludesInstance(map.forwardSyncPolicy, first)).to.equal(true)
	end)

	it("validates publication paths without making a prospective child sticky", function()
		const root, storage, archive, private, _, map = fixture()
		const policy = map.forwardSyncPolicy
		Policy.validatePublication(policy, storage, "Public")
		Policy.validatePublication(policy, archive, "Private")
		Policy.validatePublication(nil, storage, "Private")
		expect(function()
			Policy.validatePublication(policy, storage, "Private")
		end).to.throw()
		expect(next(policy.ExcludedRoots)).to.equal(nil)
		expect(function()
			Policy.validatePublication(policy, private, "Public")
		end).to.throw()
		private.Parent = root
		expect(function()
			Policy.validatePublication(policy, private, "Public")
		end).to.throw()
	end)

	it("rejects incremental overlap, protected removals and destructive ancestor updates", function()
		const root, storage, archive, first, _, map = fixture()
		map:insert("ROOT", root)
		map:insert("STORAGE", storage)
		map:insert("ARCHIVE", archive)
		map:insert("PRIVATE", first)
		const function patch()
			return { removed = {}, added = {}, updated = {} }
		end
		const overlap = patch()
		overlap.added.PRIVATE = { Name = "Private", Parent = "STORAGE" }
		expect(function()
			Policy.validatePatch(map.forwardSyncPolicy, overlap, map)
		end).to.throw()
		const removal = patch()
		removal.removed = { "PRIVATE" }
		expect(function()
			Policy.validatePatch(map.forwardSyncPolicy, removal, map)
		end).to.throw()
		const ancestor = patch()
		ancestor.updated = { { id = "STORAGE", changedClassName = "Folder", changedProperties = {} } }
		expect(function()
			Policy.validatePatch(map.forwardSyncPolicy, ancestor, map)
		end).to.throw()
		const rename = patch()
		rename.updated = { { id = "ARCHIVE", changedName = "Private", changedProperties = {} } }
		expect(function()
			Policy.validatePatch(map.forwardSyncPolicy, rename, map)
		end).to.throw()
		const publicRemoval = patch()
		publicRemoval.removed = { "ARCHIVE" }
		Policy.validatePatch(map.forwardSyncPolicy, publicRemoval, map)
	end)

	it("refuses class replacement containing a moved sticky root without reading private descendants", function()
		const root, storage, archive, private, _, map, _, privateReads = fixture()
		map:insert("ROOT", root)
		map:insert("STORAGE", storage)
		map:insert("ARCHIVE", archive)
		Policy.excludesChild(map.forwardSyncPolicy, storage, private)
		const patch = {
			added = {},
			removed = {},
			updated = { { id = "ARCHIVE", changedClassName = "Model", changedProperties = {} } },
		}
		Policy.validatePatch(map.forwardSyncPolicy, patch, map)
		private.Parent = archive
		expect(function()
			Policy.validatePatch(map.forwardSyncPolicy, patch, map)
		end).to.throw()
		expect(privateReads()).to.equal(0)
	end)

	it("checks source walks before traversing a protected child's descendants", function()
		const _, storage, _, _, _, map, _, privateReads = fixture()
		expect(function()
			Policy.visitDescendants(map.forwardSyncPolicy, storage, function() end, function() end)
		end).to.throw()
		expect(privateReads()).to.equal(0)
	end)

	it("refuses protected content entering removal cleanup before traversal or detachment", function()
		for _, boundary in { 1, 2 } do
			const _, storage, archive, private, _, map, _, privateReads = fixture()
			Policy.excludesChild(map.forwardSyncPolicy, storage, private)
			archive.GetChildren = function()
				return if private.Parent == archive then { private } else {}
			end
			local removals = 0
			local steps = 0
			const cleanup = {
				forwardSyncPolicy = map.forwardSyncPolicy,
				fromInstances = {},
				removeSubtree = InstanceMap.removeSubtree,
				removeInstance = function()
					removals += 1
				end,
			}
			const success, problem = pcall(InstanceMap.destroyInstance, cleanup, archive, function()
				steps += 1
				if steps == boundary then
					private.Parent = archive
				end
			end)
			expect(success).to.equal(false)
			expect(tostring(problem):find("protected", 1, true) ~= nil).to.equal(true)
			expect(archive.Parent).to.equal(storage)
			expect(private.Parent).to.equal(archive)
			expect(removals).to.equal(0)
			expect(privateReads()).to.equal(0)
		end
	end)

	it("checks cancellation before the next source-walk boundary", function()
		const _, _, archive, _, _, map = fixture()
		local steps = 0
		expect(function()
			Policy.visitDescendants(map.forwardSyncPolicy, archive, function()
				steps += 1
				error("Cancelled.", 0)
			end, function()
				error("A cancelled walk must not visit an instance.", 0)
			end)
		end).to.throw()
		expect(steps).to.equal(1)
	end)
end
