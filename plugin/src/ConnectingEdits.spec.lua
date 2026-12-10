return function()
	local ConnectingEdits = require(script.Parent.ConnectingEdits)
	local InstanceMap = require(script.Parent.InstanceMap)
	local diff = require(script.Parent.Reconciler.diff)
	local hydrate = require(script.Parent.Reconciler.hydrate)

	local function folder(name, parent)
		local instance = Instance.new("Folder")
		instance.Name = name
		instance.Parent = parent
		return instance
	end

	-- A loaded place with two units and a second folder to move them into, recorded the
	-- way a connecting session records it.
	local function place(step, selection)
		local root = folder("Root")
		local units = folder("Units", root)
		local tree = {
			Root = root,
			Units = units,
			Ace = folder("Ace", units),
			Douma = folder("Douma", units),
			Elsewhere = folder("Elsewhere", root),
		}
		tree.Model = folder("Model", tree.Ace)
		local edits = ConnectingEdits.start(root, step or function() end, selection)
		return tree, edits
	end

	-- Signals may be deferred to the end of the frame.
	local function settle()
		task.wait()
	end

	local function describe(changes)
		local described = {}
		for _, change in changes do
			if change.child ~= nil then
				table.insert(described, change.child.Name .. ".Added")
			else
				table.insert(described, change.instance.Name .. "." .. change.propertyName)
			end
		end
		return table.concat(described, ",")
	end

	-- The match must see the place as it was recorded, however it changes later.
	it("should show the recorded structure while the place changes", function()
		local tree, edits = place()
		local structure = edits:structure()
		tree.Ace.Parent = tree.Elsewhere
		tree.Douma.Name = "DoumaRenamed"
		local pasted = folder("Pasted", tree.Units)
		tree.Model.Parent = tree.Elsewhere

		expect(structure.parent(tree.Ace)).to.equal(tree.Units)
		expect(structure.name(tree.Douma)).to.equal("Douma")
		expect(structure.parent(tree.Model)).to.equal(tree.Ace)
		local names = {}
		for _, child in structure.children(tree.Units) do
			table.insert(names, structure.name(child))
		end
		expect(table.concat(names, ",")).to.equal("Ace,Douma")
		expect(#structure.children(tree.Ace)).to.equal(1)
		expect(structure.name(pasted)).to.equal("Pasted")
		edits:stop()
		tree.Root:Destroy()
	end)

	-- New instances come first, so a move into one can refer to it.
	it("should hand back additions, then moves and renames, then properties", function()
		local tree, edits = place()
		local created = folder("Created", tree.Elsewhere)
		folder("Inside", created)
		tree.Ace.Parent = created
		tree.Douma.Name = "DoumaRenamed"
		tree.Model:SetAttribute("Tier", 1)
		settle()
		expect(describe(edits:finish())).to.equal("Created.Added,Ace.Parent,DoumaRenamed.Name,Model.Attributes")
		tree.Root:Destroy()
	end)

	-- An existing instance moved under a new one keeps its own edits.
	it("should keep property edits on an existing instance moved into a new one", function()
		local tree, edits = place()
		local created = folder("Created", tree.Elsewhere)
		tree.Ace.Parent = created
		tree.Ace:SetAttribute("Level", 2)
		settle()
		expect(describe(edits:finish())).to.equal("Created.Added,Ace.Parent,Ace.Attributes")
		tree.Root:Destroy()
	end)

	it("should hand back nothing for an edit undone before the match", function()
		local tree, edits = place()
		tree.Ace.Parent = tree.Elsewhere
		tree.Ace.Parent = tree.Units
		settle()
		expect(describe(edits:finish())).to.equal("")
		tree.Root:Destroy()
	end)

	-- Swapping a parent and child is the case that would cycle if the place itself
	-- were rewound and replayed.
	it("should hand back a swapped parent and child without touching the place", function()
		local tree, edits = place()
		tree.Model.Parent = tree.Units
		tree.Ace.Parent = tree.Model
		settle()
		expect(describe(edits:finish())).to.equal("Ace.Parent,Model.Parent")
		expect(tree.Ace.Parent).to.equal(tree.Model)
		expect(tree.Model.Parent).to.equal(tree.Units)
		tree.Root:Destroy()
	end)

	-- On a large place, watching every instance's properties takes many yields, so the
	-- selection is watched first, all at once, since a drag moves the whole subtree.
	it("should watch the selection before the rest of the place", function()
		local changed = Instance.new("BindableEvent")
		local selected = {}
		local selection = {
			Get = function()
				return selected
			end,
			SelectionChanged = changed.Event,
		}
		local tree, edits = place(function()
			coroutine.yield()
		end, selection)
		selected = { tree.Units }
		changed:Fire()
		settle()
		tree.Model:SetAttribute("Tier", 1)
		tree.Douma:SetAttribute("Tier", 1)
		tree.Elsewhere:SetAttribute("Tier", 1)
		settle()
		expect(describe(edits:finish())).to.equal("Model.Attributes,Douma.Attributes")
		changed:Destroy()
		tree.Root:Destroy()
	end)

	it("should stop noticing edits once stopped", function()
		local tree, edits = place()
		edits:stop()
		folder("Pasted", tree.Units)
		tree.Douma:SetAttribute("Level", 2)
		settle()
		expect(describe(edits:finish())).to.equal("")
		tree.Root:Destroy()
	end)

	-- A watcher resuming after stop must not leave listeners nothing will disconnect.
	it("should refuse to watch once stopped", function()
		local tree, edits = place(function()
			coroutine.yield()
		end)
		edits:stop()
		edits:__watchProperties(tree.Douma)
		tree.Douma:SetAttribute("Level", 2)
		settle()
		expect(describe(edits:finish())).to.equal("")
		tree.Root:Destroy()
	end)

	-- The whole point: matching the recorded place keeps every moved, renamed and
	-- pasted instance out of the catch-up, so nothing is replaced or removed.
	it("should match and diff a changed place as it was recorded", function()
		local tree, edits = place()
		tree.Ace.Parent = tree.Elsewhere
		tree.Douma.Name = "DoumaRenamed"
		folder("Pasted", tree.Units)

		local function virtual(id, name, parent, children)
			return {
				Id = id,
				Name = name,
				ClassName = "Folder",
				Parent = parent,
				Properties = {},
				Children = children,
			}
		end
		local virtualInstances = {
			ROOT = virtual("ROOT", "Root", nil, { "UNITS", "ELSEWHERE" }),
			UNITS = virtual("UNITS", "Units", "ROOT", { "ACE", "DOUMA" }),
			ACE = virtual("ACE", "Ace", "UNITS", { "MODEL" }),
			MODEL = virtual("MODEL", "Model", "ACE", {}),
			DOUMA = virtual("DOUMA", "Douma", "UNITS", {}),
			ELSEWHERE = virtual("ELSEWHERE", "Elsewhere", "ROOT", {}),
		}
		local instanceMap = InstanceMap.new()
		local structure = edits:structure()
		hydrate(instanceMap, virtualInstances, "ROOT", tree.Root, nil, structure)
		local ok, patch = diff(instanceMap, virtualInstances, "ROOT", nil, structure)

		expect(ok).to.equal(true)
		expect(instanceMap.fromInstances[tree.Ace]).to.equal("ACE")
		expect(instanceMap.fromInstances[tree.Douma]).to.equal("DOUMA")
		expect(next(patch.added)).to.equal(nil)
		expect(#patch.removed).to.equal(0)
		expect(#patch.updated).to.equal(0)
		expect(describe(edits:finish())).to.equal("Pasted.Added,Ace.Parent,DoumaRenamed.Name")
		instanceMap:stop()
		tree.Root:Destroy()
	end)
end
