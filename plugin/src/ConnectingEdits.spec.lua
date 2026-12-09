return function()
	local ConnectingEdits = require(script.Parent.ConnectingEdits)

	local function folder(name, parent)
		local instance = Instance.new("Folder")
		instance.Name = name
		instance.Parent = parent
		return instance
	end

	-- A loaded place with two units and a second folder to move them into, watched
	-- the way a connecting session watches it.
	local function place()
		local root = folder("Root")
		local units = folder("Units", root)
		local tree = {
			Root = root,
			Units = units,
			Ace = folder("Ace", units),
			Douma = folder("Douma", units),
			Elsewhere = folder("Elsewhere", root),
		}
		folder("Model", tree.Ace)
		local edits = ConnectingEdits.start(root, function() end)
		return tree, edits
	end

	-- Signals may be deferred to the end of the frame.
	local function settle()
		task.wait()
	end

	-- On a large place, watching every instance's properties takes many yields. Moves
	-- and renames made before it finishes must still be caught.
	it("should catch structural edits made before properties are watched", function()
		local root = folder("Root")
		local units = folder("Units", root)
		local ace = folder("Ace", units)
		local elsewhere = folder("Elsewhere", root)
		local edits = ConnectingEdits.start(root, function()
			coroutine.yield()
		end)
		ace.Parent = elsewhere
		ace.Name = "AceRenamed"
		local rewound = edits:rewind()
		expect(ace.Parent).to.equal(units)
		expect(ace.Name).to.equal("Ace")
		edits:redo(rewound)
		expect(ace.Parent).to.equal(elsewhere)
		expect(ace.Name).to.equal("AceRenamed")
		root:Destroy()
	end)

	-- The match must see the place as it was loaded, and the user must get their
	-- edits back afterwards.
	it("should rewind moves, renames and additions for the match and redo them after", function()
		local tree, edits = place()
		tree.Ace.Parent = tree.Elsewhere
		tree.Douma.Name = "DoumaRenamed"
		local pasted = folder("RukiaEvo-2", tree.Units)
		folder("Inside", pasted)
		settle()

		local rewound = edits:rewind()
		expect(tree.Ace.Parent).to.equal(tree.Units)
		expect(tree.Douma.Name).to.equal("Douma")
		expect(pasted.Parent).to.equal(nil)

		local properties = edits:redo(rewound)
		expect(tree.Ace.Parent).to.equal(tree.Elsewhere)
		expect(tree.Douma.Name).to.equal("DoumaRenamed")
		expect(pasted.Parent).to.equal(tree.Units)
		expect(#properties).to.equal(0)
		tree.Root:Destroy()
	end)

	-- Moving an instance fires DescendantAdded on its new ancestors, which must not
	-- make it look new and get it set aside.
	it("should not treat a moved instance as new", function()
		local tree, edits = place()
		tree.Ace.Parent = tree.Elsewhere
		settle()
		local rewound = edits:rewind()
		expect(#rewound.Additions).to.equal(0)
		expect(#rewound.Structural).to.equal(1)
		edits:redo(rewound)
		tree.Root:Destroy()
	end)

	-- An instance moved into a new folder has to wait for that folder to return.
	it("should redo a move into an instance created while connecting", function()
		local tree, edits = place()
		local created = folder("Created", tree.Elsewhere)
		tree.Ace.Parent = created
		settle()
		local rewound = edits:rewind()
		expect(tree.Ace.Parent).to.equal(tree.Units)
		expect(created.Parent).to.equal(nil)
		edits:redo(rewound)
		expect(created.Parent).to.equal(tree.Elsewhere)
		expect(tree.Ace.Parent).to.equal(created)
		tree.Root:Destroy()
	end)

	-- An instance moved back where it was loaded has nothing to rewind or redo.
	it("should skip an edit that was undone before the match", function()
		local tree, edits = place()
		tree.Ace.Parent = tree.Elsewhere
		settle()
		tree.Ace.Parent = tree.Units
		settle()
		local rewound = edits:rewind()
		expect(#rewound.Structural).to.equal(0)
		edits:redo(rewound)
		expect(tree.Ace.Parent).to.equal(tree.Units)
		tree.Root:Destroy()
	end)

	-- The newest edit wins: one made between the rewind and the redo is kept.
	it("should keep an edit made after the rewind instead of redoing the older one", function()
		local tree, edits = place()
		tree.Ace.Parent = tree.Elsewhere
		settle()
		local rewound = edits:rewind()
		local later = folder("Later", tree.Root)
		tree.Ace.Parent = later
		edits:redo(rewound)
		expect(tree.Ace.Parent).to.equal(later)
		tree.Root:Destroy()
	end)

	it("should report other edited properties in order, without structure or additions", function()
		local tree, edits = place()
		tree.Douma:SetAttribute("Level", 2)
		local model = tree.Ace:FindFirstChild("Model")
		model:SetAttribute("Tier", 1)
		tree.Ace.Name = "AceRenamed"
		local pasted = folder("Pasted", tree.Units)
		settle()
		pasted:SetAttribute("Ignored", true)
		settle()

		local properties = edits:redo(edits:rewind())
		local reported = {}
		for _, entry in properties do
			table.insert(reported, entry.Instance.Name .. "." .. entry.PropertyName)
		end
		expect(table.concat(reported, ",")).to.equal("Douma.Attributes,Model.Attributes")
		tree.Root:Destroy()
	end)

	-- Selected instances, and everything a dragged model moves, are watched before the
	-- rest of a large place.
	it("should watch the selection before the rest of the place", function()
		local root = folder("Root")
		local model = Instance.new("Model")
		model.Parent = root
		local part = Instance.new("Part")
		part.Parent = model
		local untouched = Instance.new("Part")
		untouched.Parent = root
		local changed = Instance.new("BindableEvent")
		local selected = {}
		local selection = {
			Get = function()
				return selected
			end,
			SelectionChanged = changed.Event,
		}
		local edits = ConnectingEdits.start(root, function()
			coroutine.yield()
		end, selection)
		selected = { model }
		changed:Fire()
		settle()
		part.Transparency = 0.5
		untouched.Transparency = 0.5
		settle()

		local properties = edits:redo(edits:rewind())
		local reported = {}
		for _, entry in properties do
			table.insert(reported, entry.Instance.Name .. "." .. entry.PropertyName)
		end
		expect(table.concat(reported, ",")).to.equal("Part.Transparency")
		changed:Destroy()
		root:Destroy()
	end)

	it("should stop noticing edits once stopped", function()
		local tree, edits = place()
		edits:stop()
		tree.Ace.Parent = tree.Elsewhere
		tree.Douma:SetAttribute("Level", 2)
		settle()
		expect(#edits:redo({ Structural = {}, Additions = {} })).to.equal(0)
		tree.Root:Destroy()
	end)
end
