--[[
    Describes a patch the way the sync confirmation view shows it. Counts are complete;
    each detail list is a bounded page at the same zero-based offset. Added descendants
    are represented by their added roots, with their full instance count kept separately.
]]

local function sortedKeys(map)
	local keys = {}
	for key in map do
		table.insert(keys, key)
	end
	table.sort(keys)
	return keys
end

local function addedPath(patch, instanceMap, id)
	local names = {}
	local visited = {}
	while patch.added[id] ~= nil do
		assert(not visited[id], "An added subtree has cyclic ancestry.")
		visited[id] = true
		local virtualInstance = patch.added[id]
		table.insert(names, 1, virtualInstance.Name)
		id = virtualInstance.Parent
	end
	local parent = instanceMap.fromIds[id]
	if parent ~= nil then
		table.insert(names, 1, parent:GetFullName())
	end
	return table.concat(names, ".")
end

return function(patch, instanceMap, limit, offset)
	offset = offset or 0
	assert(
		type(limit) == "number" and limit % 1 == 0 and limit >= 0 and limit <= 1000,
		"A confirmation page must contain between 0 and 1000 entries."
	)
	assert(
		type(offset) == "number" and offset % 1 == 0 and offset >= 0,
		"A confirmation offset must be a nonnegative integer."
	)
	local summary = {
		removed = {},
		added = {},
		updated = {},
		counts = { removed = #patch.removed, added = 0, addedRoots = 0, updated = #patch.updated },
		offset = offset,
		limit = limit,
	}

	for index = offset + 1, math.min(#patch.removed, offset + limit) do
		local item = patch.removed[index]
		local instance = if typeof(item) == "Instance" then item else instanceMap.fromIds[item]
		table.insert(summary.removed, if instance then instance:GetFullName() else tostring(item))
	end

	local roots = {}
	for id, virtualInstance in patch.added do
		summary.counts.added += 1
		if patch.added[virtualInstance.Parent] == nil then
			table.insert(roots, id)
		end
	end
	table.sort(roots)
	summary.counts.addedRoots = #roots
	for index = offset + 1, math.min(#roots, offset + limit) do
		table.insert(summary.added, addedPath(patch, instanceMap, roots[index]))
	end

	for index = offset + 1, math.min(#patch.updated, offset + limit) do
		local update = patch.updated[index]
		local instance = instanceMap.fromIds[update.id]
		table.insert(summary.updated, {
			path = if instance then instance:GetFullName() else tostring(update.id),
			properties = sortedKeys(update.changedProperties or {}),
			changedName = update.changedName,
			changedParent = update.changedParent,
			changedClassName = update.changedClassName,
		})
	end

	local largest = math.max(summary.counts.removed, summary.counts.addedRoots, summary.counts.updated)
	summary.hasMore = offset + limit < largest
	summary.nextOffset = if summary.hasMore and limit > 0 then offset + limit else nil
	summary.complete = offset == 0 and not summary.hasMore
	return summary
end
