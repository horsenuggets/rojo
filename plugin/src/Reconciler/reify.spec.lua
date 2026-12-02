return function()
	local reify = require(script.Parent.reify)
	local reifyInstance, applyDeferredRefs = reify.reifyInstance, reify.applyDeferredRefs

	local PatchSet = require(script.Parent.Parent.PatchSet)
	local InstanceMap = require(script.Parent.Parent.InstanceMap)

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
