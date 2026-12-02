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
			protocolVersion = 15,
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

	it("rejects missing, malformed and incompatible protected policies", function()
		expect(function()
			Policy.validateInfo({ protocolVersion = 15 })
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
