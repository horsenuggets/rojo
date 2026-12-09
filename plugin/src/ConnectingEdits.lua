--[[
	Keeps the Studio edits made while a session is still connecting.

	On a large place the initial sync spends many seconds downloading and decoding the
	server's tree before it matches Studio's instances to it by name and parent. Nothing
	is tracked until that match, so an edit made meanwhile would come out of the initial
	sync as a difference to undo: a moved or renamed instance stops matching and is
	replaced by a fresh copy, a new instance is removed, and an edited property is put
	back.

	This records the place the moment the session starts connecting. Before the match it
	puts moved and renamed instances back and sets new ones aside, so the match sees the
	place as it was loaded. Once the session knows every instance, it redoes those edits,
	which then reach the session like any other Studio edit, and reports the other
	properties that were edited so the initial sync leaves them alone.
]]

local UnmanagedAttributes = require(script.Parent.Reconciler.unmanagedAttributes)

local STRUCTURAL = { Name = true, Parent = true }

local ConnectingEdits = {}
ConnectingEdits.__index = ConnectingEdits

-- Records every instance under `root` as it is now and starts watching for edits.
-- The record is taken without yielding, so no edit can slip in before it; `step`
-- paces the slower work of watching each instance's properties.
--
-- Watching every property of a large place takes seconds, so whatever `selection`
-- holds is watched first: Studio edits properties through the selection, and dragging
-- a model moves everything inside it.
function ConnectingEdits.start(root, step, selection)
	local self = setmetatable({
		__additions = {},
		__applying = false,
		__connections = {},
		__edits = {},
		__editOrder = {},
		__names = {},
		__parents = {},
		__stopped = false,
		__watched = {},
	}, ConnectingEdits)

	local descendants = root:GetDescendants()
	for _, instance in descendants do
		self.__names[instance] = instance.Name
		self.__parents[instance] = instance.Parent
	end
	-- Moving a recorded instance also fires DescendantAdded, so only unrecorded
	-- instances count as new.
	table.insert(
		self.__connections,
		root.DescendantAdded:Connect(function(instance)
			if not self.__applying and self.__names[instance] == nil then
				self.__additions[instance] = true
			end
		end)
	)

	local function watchAll(instances)
		for _, instance in instances do
			if self.__stopped then
				return
			end
			self:__watchProperties(instance)
			step()
		end
	end
	if selection ~= nil then
		local function watchSelected()
			for _, selected in selection:Get() do
				self:__watchProperties(selected)
				watchAll(selected:GetDescendants())
			end
		end
		table.insert(
			self.__connections,
			selection.SelectionChanged:Connect(function()
				task.spawn(watchSelected)
			end)
		)
		task.spawn(watchSelected)
	end
	task.spawn(watchAll, descendants)
	return self
end

-- Structure is compared against the record instead, so only other properties are
-- watched here. New instances are sent whole, so they need no watching.
function ConnectingEdits:__watchProperties(instance)
	if self.__watched[instance] or self.__names[instance] == nil then
		return
	end
	self.__watched[instance] = true
	local function changed(propertyName)
		if self.__applying or STRUCTURAL[propertyName] then
			return
		end
		local edits = self.__edits[instance]
		if edits == nil then
			edits = {}
			self.__edits[instance] = edits
		end
		if not edits[propertyName] then
			edits[propertyName] = true
			table.insert(self.__editOrder, { Instance = instance, PropertyName = propertyName })
		end
	end

	-- ValueBase overrides Changed to report only Value, as in InstanceMap.
	if instance:IsA("ValueBase") then
		table.insert(
			self.__connections,
			instance:GetPropertyChangedSignal("Value"):Connect(function()
				changed("Value")
			end)
		)
	else
		table.insert(self.__connections, instance.Changed:Connect(changed))
	end
	table.insert(
		self.__connections,
		instance.AttributeChanged:Connect(function(attributeName)
			if not UnmanagedAttributes.isUnmanaged(attributeName) then
				changed("Attributes")
			end
		end)
	)
end

-- Puts moved and renamed instances back where they were loaded and sets new ones
-- aside. Returns what `redo` needs to put the edits back.
function ConnectingEdits:rewind()
	assert(not self.__stopped, "Cannot rewind stopped connecting edits.")
	local rewound = { Structural = {}, Additions = {} }
	self.__applying = true

	-- Only the topmost new instance needs to leave; its descendants go with it. This
	-- comes first so a moved instance inside a new one is found where the user put it.
	for instance in self.__additions do
		local parent = instance.Parent
		if parent ~= nil and not self.__additions[parent] then
			local detached = pcall(function()
				instance.Parent = nil
			end)
			if detached then
				table.insert(rewound.Additions, { Instance = instance, Parent = parent })
			end
		end
	end

	for instance, loadedName in self.__names do
		local loadedParent = self.__parents[instance]
		local name, parent = instance.Name, instance.Parent
		if name == loadedName and parent == loadedParent then
			continue
		end
		-- A deleted instance stays deleted; the initial sync treats it as missing,
		-- exactly as it would have without this.
		if parent == nil then
			continue
		end
		local moved = pcall(function()
			instance.Parent = loadedParent
			instance.Name = loadedName
		end)
		if moved then
			table.insert(rewound.Structural, {
				Instance = instance,
				Name = name,
				Parent = parent,
				LoadedName = loadedName,
				LoadedParent = loadedParent,
			})
		end
	end

	self.__applying = false
	return rewound
end

-- Redoes the edits `rewind` put back, unless they were edited again in between, and
-- stops watching. Returns the other edited properties in the order they were first
-- edited, as `{ Instance, PropertyName }` entries.
function ConnectingEdits:redo(rewound)
	self:stop()
	for _, addition in rewound.Additions do
		if addition.Instance.Parent == nil then
			pcall(function()
				addition.Instance.Parent = addition.Parent
			end)
		end
	end
	for _, edit in rewound.Structural do
		local instance = edit.Instance
		if instance.Parent == edit.LoadedParent and instance.Name == edit.LoadedName then
			pcall(function()
				instance.Name = edit.Name
				instance.Parent = edit.Parent
			end)
		end
	end

	local properties = {}
	for _, entry in self.__editOrder do
		if not self:__isAddition(entry.Instance) then
			table.insert(properties, entry)
		end
	end
	return properties
end

-- New instances are sent whole, so their own property edits are not reported.
function ConnectingEdits:__isAddition(instance)
	local current = instance
	while current ~= nil do
		if self.__additions[current] then
			return true
		end
		current = current.Parent
	end
	return false
end

function ConnectingEdits:stop()
	if self.__stopped then
		return
	end
	self.__stopped = true
	for _, connection in self.__connections do
		connection:Disconnect()
	end
	self.__connections = {}
	self.__names, self.__parents, self.__watched = {}, {}, {}
end

return ConnectingEdits
