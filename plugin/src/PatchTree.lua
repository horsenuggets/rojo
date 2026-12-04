--[[
	Methods to turn PatchSets into trees matching the DataModel containing
	the changes and metadata for use in the PatchVisualizer component.
]]

local HttpService = game:GetService("HttpService")

local Rojo = script:FindFirstAncestor("Rojo")
local Plugin = Rojo.Plugin
local Packages = Rojo.Packages

local Log = require(Packages.Log)

local Timer = require(Plugin.Timer)
local Types = require(Plugin.Types)
local decodeValue = require(Plugin.Reconciler.decodeValue)
local getProperty = require(Plugin.Reconciler.getProperty)
local MAX_VALUE_DEPTH = 64
local MAX_VALUE_ITEMS = 10000

local function yieldIfNeeded(clock)
	if os.clock() - clock > 1 / 20 then
		task.wait()
		return os.clock()
	end
	return clock
end

local function alphabeticalNext(t, state)
	-- Equivalent of the next function, but returns the keys in the alphabetic
	-- order of node names. We use a temporary ordered key table that is stored in the
	-- table being iterated.

	local key = nil
	if state == nil then
		-- First iteration, generate the index
		local orderedIndex, i = table.create(5), 0
		for k in t do
			i += 1
			orderedIndex[i] = k
		end
		table.sort(orderedIndex, function(a, b)
			local nodeA, nodeB = t[a], t[b]
			return (nodeA.name or "") < (nodeB.name or "")
		end)

		t.__orderedIndex = orderedIndex
		key = orderedIndex[1]
	else
		-- Fetch the next value
		for i, orderedState in t.__orderedIndex do
			if orderedState == state then
				key = t.__orderedIndex[i + 1]
				break
			end
		end
	end

	if key then
		return key, t[key]
	end

	-- No more value to return, cleanup
	t.__orderedIndex = nil

	return
end

local function alphabeticalPairs(t)
	-- Equivalent of the pairs() iterator, but sorted
	return alphabeticalNext, t, nil
end

local Tree = {}
Tree.__index = Tree

function Tree.new()
	local tree = {
		idToNode = {},
		ROOT = {
			className = "DataModel",
			name = "ROOT",
			children = {},
		},
	}
	-- Add ROOT to idToNode or it won't be found by getNode since that searches *within* ROOT
	tree.idToNode["ROOT"] = tree.ROOT

	return setmetatable(tree, Tree)
end

-- Iterates over all nodes and counts them up
function Tree:getCount()
	local count = 0
	self:forEach(function()
		count += 1
	end)
	return count
end

-- Iterates over all sub-nodes, depth first
-- node is where to start from, defaults to root
-- depth is used for recursion but can be used to set the starting depth
function Tree:forEach(callback, node, depth)
	depth = depth or 1
	for _, child in alphabeticalPairs(if node then node.children else self.ROOT.children) do
		callback(child, depth)
		if type(child.children) == "table" then
			self:forEach(callback, child, depth + 1)
		end
	end
end

-- Finds a node by id, depth first
-- searchNode is the node to start the search within, defaults to root
function Tree:getNode(id, searchNode)
	if self.idToNode[id] then
		return self.idToNode[id]
	end

	local searchChildren = (searchNode or self.ROOT).children
	for nodeId, node in searchChildren do
		if nodeId == id then
			self.idToNode[id] = node
			return node
		end
		local descendant = self:getNode(id, node)
		if descendant then
			return descendant
		end
	end

	return nil
end

function Tree:doesNodeExist(id)
	return self.idToNode[id] ~= nil
end

-- Adds a node to the tree as a child of the node with id == parent
-- If parent is nil, it defaults to root
-- props must contain id, and cannot contain children or parentId
-- other than those three, it can hold anything
function Tree:addNode(parent, props)
	assert(props.id, "props must contain id")

	parent = parent or "ROOT"

	if self:doesNodeExist(props.id) then
		-- Update existing node
		local node = self:getNode(props.id)
		for k, v in props do
			node[k] = v
		end
		return node
	end

	local node = table.clone(props)
	node.children = {}
	node.parentId = parent

	local parentNode = self:getNode(parent)
	if not parentNode then
		Log.warn("Failed to create node since parent doesnt exist: {}, {}", parent, props)
		return
	end

	parentNode.children[node.id] = node
	self.idToNode[node.id] = node

	return node
end

-- Given a list of ancestor ids in descending order, builds the nodes for them
-- using the patch and instanceMap info
function Tree:buildAncestryNodes(previousId: string?, ancestryIds: { string }, patch, instanceMap, check)
	local clock = os.clock()
	-- Build nodes for ancestry by going up the tree
	previousId = previousId or "ROOT"

	for _, ancestorId in ancestryIds do
		clock = yieldIfNeeded(clock)
		check()

		local value = instanceMap.fromIds[ancestorId] or patch.added[ancestorId]
		local instance = if typeof(value) == "Instance" then value else nil
		check(instance)
		if not value then
			Log.warn("Failed to find ancestor object for " .. ancestorId)
			continue
		end
		local className = value.ClassName
		check(instance)
		local name = value.Name
		self:addNode(previousId, {
			id = ancestorId,
			className = className,
			name = name,
			instance = instance,
		})
		previousId = ancestorId
	end
end

local PatchTree = {}
local CANCELLED = {}

-- Guards may throw after a cooperative yield. Unwind only this render's timer scopes,
-- leaving callers' scopes intact, and never turn a refused render into a partial tree.
local function render(isCurrent, checkAccess, callback)
	local depth = 0
	local observed = {}
	local function check(value)
		if isCurrent and not isCurrent() then
			error(CANCELLED, 0)
		end
		if checkAccess then
			checkAccess(if typeof(value) == "Instance" then value else nil)
			if typeof(value) == "Instance" then
				observed[value] = true
			elseif type(value) == "table" then
				-- Property values can contain references, not just scalar Instances.
				local seen, count, clock = {}, 0, os.clock()
				local function visit(item, valueDepth)
					clock = yieldIfNeeded(clock)
					check()
					count += 1
					assert(
						count <= MAX_VALUE_ITEMS and valueDepth <= MAX_VALUE_DEPTH,
						"Patch value exceeds display limits."
					)
					if typeof(item) == "Instance" then
						check(item)
					elseif type(item) == "table" and not seen[item] then
						seen[item] = true
						-- Raw iteration never invokes a supplied __iter or __index.
						for key, child in next, item do
							visit(key, valueDepth + 1)
							visit(child, valueDepth + 1)
						end
					end
				end
				visit(value, 0)
			end
		end
	end
	local function fence()
		check()
		for instance in observed do
			check(instance)
		end
	end
	local function start(label)
		Timer.start(label, "wall")
		depth += 1
	end
	local function stop()
		Timer.stop()
		depth -= 1
	end
	local success, result = pcall(callback, check, fence, start, stop)
	while depth > 0 do
		stop()
	end
	if not success then
		if result == CANCELLED then
			return nil
		end
		error(result, 0)
	end
	return result
end

-- Builds a new tree from a patch and instanceMap. The optional access guard is tied
-- to the original preview, independently of the App's ownership predicate.
local function build(patch, instanceMap, changeListHeaders, check, fence, start, stop, snapshotValues)
	check()
	start("PatchTree.build")
	local clock = os.clock()
	local function read(instance, property)
		check(instance)
		local value = instance[property]
		check(value)
		return value
	end
	local function snapshot(value)
		if not snapshotValues then
			return value
		end
		local seen, count = {}, 0
		local function textValue(text)
			-- DisplayValue already supports table text representations. This immutable
			-- wrapper captures only text, never the referent or a caller's metamethod.
			return table.freeze(setmetatable(
				{},
				table.freeze({
					__tostring = function()
						return text
					end,
				})
			))
		end
		local function copy(item, depth)
			clock = yieldIfNeeded(clock)
			check()
			count += 1
			assert(count <= MAX_VALUE_ITEMS and depth <= MAX_VALUE_DEPTH, "Patch value exceeds display limits.")
			local kind = typeof(item)
			if kind == "Instance" then
				check(item)
				local name = item.Name
				check(item)
				return textValue((string.gsub(name, "%s", " ")))
			elseif type(item) == "table" then
				if seen[item] then
					return seen[item]
				end
				local result = {}
				seen[item] = result
				for key, child in next, item do
					result[copy(key, depth + 1)] = copy(child, depth + 1)
				end
				return table.freeze(result)
			elseif kind == "userdata" or kind == "function" or kind == "thread" then
				return textValue("[Unsupported value]")
			end
			-- Roblox value datatypes are immutable. Retain Color3 in particular so
			-- the existing color blot and other scalar visualizations still work.
			return item
		end
		return copy(value, 0)
	end
	local pending = {}
	local renderMap = {
		fromIds = setmetatable({}, { __index = instanceMap.fromIds }),
		fromInstances = setmetatable({}, { __index = instanceMap.fromInstances }),
	}
	local function stage(id, instance)
		check(instance)
		renderMap.fromIds[id], renderMap.fromInstances[instance] = instance, id
		pending[id] = instance
	end

	local tree = Tree.new()

	local knownAncestors = {}
	local updatesById

	-- Resolve the same virtual/live ancestry used for additions. Structural detail
	-- cells keep strings, not live references for the UI to inspect after this guard.
	local function ancestry(parentId, parentObject, destination, stopAtKnown)
		if destination and updatesById == nil then
			updatesById = {}
			for _, change in patch.updated do
				clock = yieldIfNeeded(clock)
				check()
				updatesById[change.id] = change
			end
		end
		local ids, names, seen = {}, {}, {}
		local previousId
		while parentId or parentObject do
			clock = yieldIfNeeded(clock)
			check()
			parentObject = parentObject or instanceMap.fromIds[parentId]
			check(parentObject)
			local key = parentId or parentObject
			assert(not seen[key], "Patch ancestry is cyclic.")
			seen[key] = true
			if stopAtKnown and knownAncestors[parentId] then
				previousId = parentId
				break
			end
			if parentId then
				table.insert(ids, 1, parentId)
			end
			local parentData = patch.added[parentId]
			local update = if destination then updatesById[parentId] else nil
			if parentData then
				if not stopAtKnown then
					table.insert(names, 1, parentData.Name)
				end
				parentId, parentObject = parentData.Parent, nil
			elseif parentObject then
				if not stopAtKnown and parentObject ~= game then
					table.insert(
						names,
						1,
						if update and update.changedName then update.changedName else read(parentObject, "Name")
					)
				end
				if update and update.changedParent then
					parentId, parentObject = update.changedParent, nil
				else
					parentObject = read(parentObject, "Parent")
					parentId = renderMap.fromInstances[parentObject]
				end
			else
				error("Patch destination ancestry is unavailable.", 0)
			end
		end
		return ids, previousId, if #names > 0 then table.concat(names, ".") else "[Unparented]"
	end

	start("patch.updated")
	for _, change in patch.updated do
		clock = yieldIfNeeded(clock)
		check()

		local instance = instanceMap.fromIds[change.id]
		if not instance then
			continue
		end

		-- Gather ancestors from existing DOM
		local ancestryIds = {}
		local parentObject = read(instance, "Parent")
		local parentId = renderMap.fromInstances[parentObject]
		local previousId = nil
		while parentObject do
			if knownAncestors[parentId] then
				-- We've already added this ancestor
				previousId = parentId
				break
			end

			table.insert(ancestryIds, 1, parentId)
			knownAncestors[parentId] = true
			parentObject = read(parentObject, "Parent")
			parentId = renderMap.fromInstances[parentObject]
		end

		tree:buildAncestryNodes(previousId, ancestryIds, patch, renderMap, check)
		check()

		-- Gather detail text
		local changeList, changeInfo = nil, nil
		if next(change.changedProperties) or change.changedName or change.changedParent or change.changedClassName then
			changeList = {}

			local changeIndex = 0
			local function addProp(prop: string, current: any?, incoming: any?, metadata: any?)
				changeIndex += 1
				changeList[changeIndex] = { prop, snapshot(current), snapshot(incoming), metadata }
			end

			-- Gather the changes

			if change.changedParent then
				local _, _, currentPath = ancestry(nil, read(instance, "Parent"), false, false)
				local _, _, destinationPath = ancestry(change.changedParent, nil, true, false)
				addProp("Parent", currentPath, destinationPath)
			end
			if change.changedClassName then
				addProp("ClassName", read(instance, "ClassName"), change.changedClassName)
				addProp("Identity", "Existing instance", "Destructive replacement (new instance)")
			end
			if change.changedName then
				addProp("Name", read(instance, "Name"), change.changedName)
			end

			for prop, incoming in change.changedProperties do
				check()
				local incomingSuccess, incomingValue = decodeValue(incoming, renderMap)
				if incomingSuccess then
					check(incomingValue)
				end
				check(instance)
				local currentSuccess, currentValue = getProperty(instance, prop)
				check(instance)
				if currentSuccess then
					check(currentValue)
				end

				addProp(
					prop,
					if currentSuccess then currentValue else "[Error]",
					if incomingSuccess then incomingValue else select(2, next(incoming))
				)
			end

			changeInfo = {
				edits = changeIndex,
			}

			-- Sort changes and add header
			table.sort(changeList, function(a, b)
				return a[1] < b[1]
			end)
			table.insert(changeList, 1, changeListHeaders)
		end

		-- Add this node to tree
		tree:addNode(renderMap.fromInstances[read(instance, "Parent")], {
			id = change.id,
			patchType = "Edit",
			className = read(instance, "ClassName"),
			name = read(instance, "Name"),
			instance = instance,
			changeInfo = changeInfo,
			changeList = changeList,
		})
	end
	stop()

	start("patch.removed")
	for _, idOrInstance in patch.removed do
		clock = yieldIfNeeded(clock)
		check()

		local instance = if Types.RbxId(idOrInstance) then instanceMap.fromIds[idOrInstance] else idOrInstance
		if not instance then
			-- If we're viewing a past patch, the instance is already removed
			-- and we therefore cannot get the tree for it anymore
			continue
		end

		-- Gather ancestors from existing DOM
		-- (note that they may have no ID if they're being removed as unknown)
		local ancestryIds = {}
		local parentObject = read(instance, "Parent")
		local parentId = renderMap.fromInstances[parentObject] or HttpService:GenerateGUID(false)
		local previousId = nil
		while parentObject do
			if knownAncestors[parentId] then
				-- We've already added this ancestor
				previousId = parentId
				break
			end

			stage(parentId, parentObject)
			table.insert(ancestryIds, 1, parentId)
			knownAncestors[parentId] = true
			parentObject = read(parentObject, "Parent")
			parentId = renderMap.fromInstances[parentObject] or HttpService:GenerateGUID(false)
		end

		tree:buildAncestryNodes(previousId, ancestryIds, patch, renderMap, check)
		check()

		-- Add this node to tree
		check(instance)
		local nodeId = renderMap.fromInstances[instance] or HttpService:GenerateGUID(false)
		stage(nodeId, instance)
		tree:addNode(renderMap.fromInstances[read(instance, "Parent")], {
			id = nodeId,
			patchType = "Remove",
			className = read(instance, "ClassName"),
			name = read(instance, "Name"),
			instance = instance,
		})
	end
	stop()

	start("patch.added")
	for id, change in patch.added do
		clock = yieldIfNeeded(clock)
		check()

		-- Gather ancestors from existing DOM or future additions
		local ancestryIds, previousId = ancestry(change.Parent, nil, false, true)
		for _, ancestorId in ancestryIds do
			knownAncestors[ancestorId] = true
		end

		tree:buildAncestryNodes(previousId, ancestryIds, patch, renderMap, check)
		check()

		-- Gather detail text
		local changeList, changeInfo = nil, nil
		if next(change.Properties) then
			changeList = {}

			local changeIndex = 0
			local function addProp(prop: string, incoming: any)
				changeIndex += 1
				changeList[changeIndex] = { prop, "N/A", snapshot(incoming) }
			end

			for prop, incoming in change.Properties do
				check()
				local success, incomingValue = decodeValue(incoming, renderMap)
				if success then
					check(incomingValue)
				end
				addProp(prop, if success then incomingValue else select(2, next(incoming)))
			end

			changeInfo = {
				edits = changeIndex,
			}

			-- Sort changes and add header
			table.sort(changeList, function(a, b)
				return a[1] < b[1]
			end)
			table.insert(changeList, 1, changeListHeaders)
		end

		-- Add this node to tree
		local instance = instanceMap.fromIds[id]
		check(instance)
		tree:addNode(change.Parent, {
			id = change.Id,
			patchType = "Add",
			className = change.ClassName,
			name = change.Name,
			changeInfo = changeInfo,
			changeList = changeList,
			instance = instance,
		})
	end
	stop()

	-- Nothing discovered by a partial render enters the real map. Validate every
	-- identity used earlier as well, since another branch may have yielded afterward.
	fence()
	for id, instance in pending do
		check(instance)
		check(instanceMap.fromIds[id])
	end
	for id, instance in pending do
		check(instance)
		check(instanceMap.fromIds[id])
		instanceMap:insert(id, instance)
	end
	stop()
	return tree
end

function PatchTree.build(patch, instanceMap, changeListHeaders, isCurrent, checkAccess)
	return render(isCurrent, checkAccess, function(check, fence, start, stop)
		return build(patch, instanceMap, changeListHeaders, check, fence, start, stop, checkAccess ~= nil)
	end)
end

-- Updates the metadata of a tree with the unapplied patch and currently existing instances
-- Builds a new tree from the data if one isn't provided
-- Always returns a new tree for immutability purposes in Roact
local function updateMetadata(tree, patch, instanceMap, unappliedPatch, check, fence, start, stop, snapshotValues)
	check()
	start("PatchTree.updateMetadata")
	if tree then
		-- A shallow copy is enough for our purposes here since we really only need a new top-level object
		-- for immutable comparison checks in Roact
		tree = table.clone(tree)
	else
		tree = build(patch, instanceMap, nil, check, fence, start, stop, snapshotValues)
	end
	-- Cached values may have become private since the precommit render too.
	tree:forEach(function(node)
		check(node.instance)
		check(node.changeList)
	end)

	-- Update isWarning metadata
	start("isWarning")
	for _, failedChange in unappliedPatch.updated do
		local node = tree:getNode(failedChange.id)
		if not node then
			continue
		end

		node.isWarning = true
		Log.trace("Marked node as warning: {} {}", node.id, node.name)

		if not node.changeList then
			continue
		end

		local warnings = 0
		for _, change in node.changeList do
			local property = change[1]
			local propertyFailedToApply = if property == "Name"
				then failedChange.changedName ~= nil
				elseif property == "Parent" then failedChange.changedParent ~= nil
				elseif property == "ClassName" or property == "Identity" then failedChange.changedClassName ~= nil
				else failedChange.changedProperties[property] ~= nil

			if not propertyFailedToApply then
				-- This change didn't fail, no need to mark
				continue
			end

			warnings += 1
			if change[4] == nil then
				change[4] = { isWarning = true }
			else
				change[4].isWarning = true
			end
			Log.trace("  Marked property as warning: {}.{}", node.name, property)
		end

		node.changeInfo = {
			edits = (node.changeInfo.edits or (#node.changeList - 1)) - warnings,
			failed = if warnings > 0 then warnings else nil,
		}
	end
	for failedAdditionId in unappliedPatch.added do
		local node = tree:getNode(failedAdditionId)
		if not node then
			continue
		end

		node.isWarning = true
		Log.trace("Marked node as warning: {} {}", node.id, node.name)

		if not node.changeList then
			continue
		end

		for _, change in node.changeList do
			-- Failed addition means that all properties failed to be added
			if change[4] == nil then
				change[4] = { isWarning = true }
			else
				change[4].isWarning = true
			end
			Log.trace("  Marked property as warning: {}.{}", node.name, change[1])
		end

		node.changeInfo = {
			failed = node.changeInfo.edits or (#node.changeList - 1),
		}
	end
	for _, failedRemovalIdOrInstance in unappliedPatch.removed do
		check(failedRemovalIdOrInstance)
		local failedRemovalId = if Types.RbxId(failedRemovalIdOrInstance)
			then failedRemovalIdOrInstance
			else instanceMap.fromInstances[failedRemovalIdOrInstance]
		if not failedRemovalId then
			continue
		end

		local node = tree:getNode(failedRemovalId)
		if not node then
			continue
		end

		node.isWarning = true
		Log.trace("Marked node as warning: {} {}", node.id, node.name)
	end
	stop()

	-- Update if instances exist
	start("instanceAncestry")
	tree:forEach(function(node)
		check(node.instance)
		if node.instance then
			local parent = node.instance.Parent
			check(parent)
			if parent == nil and node.instance ~= game then
				-- This instance has been removed
				Log.trace("Removed instance from node: {} {}", node.id, node.name)
				node.instance = nil
			end
		else
			-- This instance may have been added
			local instance = instanceMap.fromIds[node.id]
			check(instance)
			node.instance = instance
			if node.instance then
				Log.trace("Added instance to node: {} {}", node.id, node.name)
			end
		end
	end)
	stop()

	fence()
	stop()
	return tree
end

function PatchTree.updateMetadata(tree, patch, instanceMap, unappliedPatch, isCurrent, checkAccess)
	return render(isCurrent, checkAccess, function(check, fence, start, stop)
		return updateMetadata(tree, patch, instanceMap, unappliedPatch, check, fence, start, stop, checkAccess ~= nil)
	end)
end

return PatchTree
