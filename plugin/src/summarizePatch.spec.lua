return function()
	local InstanceMap = require(script.Parent.InstanceMap)
	local summarizePatch = require(script.Parent.summarizePatch)

	local function fixture()
		local root = Instance.new("Folder")
		root.Name = "Root"
		local existing = Instance.new("Part")
		existing.Name = "Existing"
		existing.Parent = root
		local unknown = Instance.new("Folder")
		unknown.Name = "Unknown"
		unknown.Parent = root

		local instanceMap = InstanceMap.new()
		instanceMap:insert("ROOT", root)
		instanceMap:insert("EXISTING", existing)

		local patch = {
			removed = { unknown },
			added = {
				NEW = { Parent = "ROOT", Name = "New", ClassName = "Folder", Properties = {}, Children = { "CHILD" } },
				CHILD = { Parent = "NEW", Name = "Child", ClassName = "Folder", Properties = {}, Children = {} },
			},
			updated = {
				{ id = "EXISTING", changedProperties = { Transparency = {}, Anchored = {} } },
			},
		}
		return root, patch, instanceMap
	end

	it("should describe removals, added roots, and updated properties", function()
		local root, patch, instanceMap = fixture()
		local summary = summarizePatch(patch, instanceMap, 10)

		expect(summary.counts.removed).to.equal(1)
		expect(summary.counts.added).to.equal(2)
		expect(summary.counts.addedRoots).to.equal(1)
		expect(summary.counts.updated).to.equal(1)
		expect(summary.removed[1]).to.equal("Root.Unknown")
		expect(#summary.added).to.equal(1)
		expect(summary.added[1]).to.equal("Root.New")
		expect(summary.updated[1].path).to.equal("Root.Existing")
		expect(table.concat(summary.updated[1].properties, ",")).to.equal("Anchored,Transparency")
		root:Destroy()
	end)

	it("should cap listed entries while keeping complete counts", function()
		local root, patch, instanceMap = fixture()
		local summary = summarizePatch(patch, instanceMap, 0)

		expect(#summary.removed).to.equal(0)
		expect(#summary.added).to.equal(0)
		expect(#summary.updated).to.equal(0)
		expect(summary.counts.removed).to.equal(1)
		expect(summary.counts.addedRoots).to.equal(1)
		expect(summary.counts.updated).to.equal(1)
		root:Destroy()
	end)

	it("should page all removal and update details without claiming a partial page is complete", function()
		local root, patch, instanceMap = fixture()
		table.insert(patch.removed, "MISSING")
		table.insert(patch.updated, { id = "MISSING", changedProperties = {} })
		local first = summarizePatch(patch, instanceMap, 1)
		expect(first.complete).to.equal(false)
		expect(first.hasMore).to.equal(true)
		expect(first.nextOffset).to.equal(1)
		local second = summarizePatch(patch, instanceMap, 1, first.nextOffset)
		expect(second.complete).to.equal(false)
		expect(second.hasMore).to.equal(false)
		expect(second.removed[1]).to.equal("MISSING")
		expect(second.updated[1].path).to.equal("MISSING")
		expect(summarizePatch(patch, instanceMap, 10).complete).to.equal(true)
		root:Destroy()
	end)

	it("should authorize ancestors before native path inspection and recheck after a yield", function()
		local environment = getfenv(summarizePatch)
		local originalTypeof = environment.typeof
		local private = {}
		local pathReads = 0
		local leaf = {
			Parent = private,
			GetFullName = function()
				pathReads += 1
				return "Must not be exposed"
			end,
		}
		environment.typeof = function(value)
			return if value == leaf or value == private then "Instance" else originalTypeof(value)
		end
		local stale = false
		local success, result
		local thread = coroutine.create(function()
			success, result = pcall(
				summarizePatch,
				{
					removed = { leaf },
					added = {},
					updated = {},
				},
				{ fromIds = {} },
				1,
				0,
				function(instance)
					assert(not stale, "The original preview is stale.")
					if instance == private then
						coroutine.yield("checking ancestor")
						assert(not stale, "The original preview is stale.")
					end
				end
			)
		end)
		local resumed, boundary = coroutine.resume(thread)
		stale = true
		local finished = coroutine.resume(thread)
		environment.typeof = originalTypeof
		expect(resumed).to.equal(true)
		expect(boundary).to.equal("checking ancestor")
		expect(finished).to.equal(true)
		expect(success).to.equal(false)
		expect(type(result)).to.equal("string")
		expect(pathReads).to.equal(0)
	end)

	it("should refuse an inspection that exceeds its synchronous budget", function()
		local environment = getfenv(summarizePatch)
		local originalOs = environment.os
		local time = 0
		environment.os = {
			clock = function()
				time += 1
				return time
			end,
		}
		local success = pcall(summarizePatch, { removed = {}, added = {}, updated = {} }, { fromIds = {} }, 0)
		environment.os = originalOs
		expect(success).to.equal(false)
	end)

	it("should reject malformed confirmation pages", function()
		local root, patch, instanceMap = fixture()
		for _, limit in { -1, 0.5, 1001 } do
			expect(function()
				summarizePatch(patch, instanceMap, limit)
			end).to.throw()
		end
		expect(function()
			summarizePatch(patch, instanceMap, 1, -1)
		end).to.throw()
		root:Destroy()
	end)

	it("should return the same summary for the same patch", function()
		local root, patch, instanceMap = fixture()
		local first = summarizePatch(patch, instanceMap, 10)
		local second = summarizePatch(patch, instanceMap, 10)
		expect(first.removed[1]).to.equal(second.removed[1])
		expect(first.added[1]).to.equal(second.added[1])
		expect(first.updated[1].path).to.equal(second.updated[1].path)
		root:Destroy()
	end)
end
