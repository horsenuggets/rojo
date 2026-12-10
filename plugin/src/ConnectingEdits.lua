--[[
	Keeps the Studio edits made while a session is still connecting.

	On a large place the initial sync spends many seconds downloading and decoding the
	server's tree, and more matching Studio's instances to it by name and parent. Nothing
	is tracked until that match, so an edit made meanwhile would come out of the initial
	sync as a difference to undo: a moved or renamed instance stops matching and is
	replaced by a fresh copy, a new instance is removed, and an edited property is put
	back.

	This records the place's names, parents and children the moment the session starts
	connecting, and the initial sync matches against that record instead of the live
	place, which keeps changing while the walk yields. The place itself is never
	touched. Once the match is done, the edits made since are handed back to the session
	like any other Studio edit.
]]

local UnmanagedAttributes = require(script.Parent.Reconciler.unmanagedAttributes)
local liveStructure = require(script.Parent.Reconciler.liveStructure)

local STRUCTURAL = { Name = true, Parent = true }

local ConnectingEdits = {}
ConnectingEdits.__index = ConnectingEdits

-- Records every instance under `root` as it is now and starts watching for edits.
-- The record is taken without yielding, so no edit can slip in before it; `step`
-- paces the slower work of watching each instance's properties.
--
-- Watching every property of a large place takes seconds, so whatever `selection`
-- holds is watched first: Studio edits properties through the selection, and dragging
-- a model moves everything inside it. A selected subtree is watched without yielding,
-- since a drag could otherwise move parts whose listeners aren't installed yet.
function ConnectingEdits.start(root, step, selection)
	local self = setmetatable({
		__additions = {},
		__additionOrder = {},
		__children = {},
		__connections = {},
		__descendants = root:GetDescendants(),
		__editOrder = {},
		__edits = {},
		__names = {},
		__parents = {},
		__root = root,
		__stopped = false,
		__watched = {},
	}, ConnectingEdits)

	self.__children[root] = {}
	for _, instance in self.__descendants do
		local parent = instance.Parent
		self.__names[instance] = instance.Name
		self.__parents[instance] = parent
		self.__children[instance] = self.__children[instance] or {}
		-- A parent the plugin can't see is left out of GetDescendants.
		local siblings = self.__children[parent]
		if siblings == nil then
			siblings = {}
			self.__children[parent] = siblings
		end
		table.insert(siblings, instance)
	end

	-- Moving a recorded instance also fires DescendantAdded, so only unrecorded
	-- instances count as new.
	table.insert(
		self.__connections,
		root.DescendantAdded:Connect(function(instance)
			if self.__names[instance] == nil and not self.__additions[instance] then
				self.__additions[instance] = true
				table.insert(self.__additionOrder, instance)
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
				for _, descendant in selected:GetDescendants() do
					self:__watchProperties(descendant)
				end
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
	task.spawn(watchAll, self.__descendants)
	return self
end

-- Structure is compared against the record instead, so only other properties are
-- watched here. New instances are sent whole, so they need no watching.
function ConnectingEdits:__watchProperties(instance)
	if self.__stopped or self.__watched[instance] or self.__names[instance] == nil then
		return
	end
	self.__watched[instance] = true
	local function changed(propertyName)
		if STRUCTURAL[propertyName] then
			return
		end
		local edits = self.__edits[instance]
		if edits == nil then
			edits = {}
			self.__edits[instance] = edits
		end
		if not edits[propertyName] then
			edits[propertyName] = true
			table.insert(self.__editOrder, { instance = instance, propertyName = propertyName })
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

-- The recorded place, in the shape hydration and diffing read. Instances added since
-- the record are left out, as if they didn't exist yet.
function ConnectingEdits:structure()
	local names, parents, children = self.__names, self.__parents, self.__children
	return {
		children = function(instance)
			local recorded = children[instance]
			if recorded == nil then
				return liveStructure.children(instance)
			end
			return recorded
		end,
		name = function(instance)
			return names[instance] or liveStructure.name(instance)
		end,
		parent = function(instance)
			if names[instance] == nil then
				return liveStructure.parent(instance)
			end
			return parents[instance]
		end,
	}
end

-- Stops watching and returns every edit made since the record, oldest kind first, as
-- held changes: `{ child }` for a new instance, `{ instance, propertyName }` for an
-- edit. New instances come first so a move into one can refer to it.
function ConnectingEdits:finish()
	local changes = {}
	for _, instance in self.__additionOrder do
		local parent = instance.Parent
		if parent ~= nil and not self.__additions[parent] then
			table.insert(changes, { child = instance })
		end
	end
	for _, instance in self.__descendants do
		if instance.Name ~= self.__names[instance] then
			table.insert(changes, { instance = instance, propertyName = "Name" })
		end
		if instance.Parent ~= self.__parents[instance] then
			table.insert(changes, { instance = instance, propertyName = "Parent" })
		end
	end
	for _, entry in self.__editOrder do
		table.insert(changes, entry)
	end
	self:stop()
	return changes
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
end

return ConnectingEdits
