--[[
    Describes a patch the way the sync confirmation view shows it. Counts are complete;
    each detail list is a bounded page at the same zero-based offset. Added descendants
    are represented by their added roots, with their full instance count kept separately.
]]

local function sortedKeys(map, check)
	local keys = {}
	for key in map do
		check()
		table.insert(keys, key)
	end
	table.sort(keys)
	return keys
end

local function addedPath(patch, instanceMap, id, check, fullName)
	local names = {}
	local visited = {}
	while patch.added[id] ~= nil do
		check()
		assert(not visited[id], "An added subtree has cyclic ancestry.")
		visited[id] = true
		local virtualInstance = patch.added[id]
		table.insert(names, 1, virtualInstance.Name)
		id = virtualInstance.Parent
	end
	local parent = instanceMap.fromIds[id]
	if parent ~= nil then
		table.insert(names, 1, fullName(parent))
	end
	return table.concat(names, ".")
end

return function(patch, instanceMap, limit, offset, checkAccess)
	-- A page is all-or-nothing. Keep the original preview guard, including for empty
	-- pages, and refuse oversized synchronous work instead of returning partial counts.
	local deadline = os.clock() + 0.1
	local observed = {}
	local function check(instance)
		assert(os.clock() <= deadline, "Confirmation summary exceeded its inspection budget.")
		if checkAccess then
			checkAccess(instance)
		end
		if instance then
			observed[instance] = true
		end
	end
	local function fullName(instance)
		-- GetFullName reads ancestors internally. Authorize those identities first,
		-- rather than treating access to a leaf as permission to inspect its path.
		local ancestor = instance
		local seen = {}
		while ancestor do
			check(ancestor)
			assert(not seen[ancestor], "Confirmation ancestry is cyclic.")
			seen[ancestor] = true
			ancestor = ancestor.Parent
		end
		check(instance)
		local path = instance:GetFullName()
		check(instance)
		return path
	end
	check()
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
		check()
		local item = patch.removed[index]
		local instance = if typeof(item) == "Instance" then item else instanceMap.fromIds[item]
		table.insert(
			summary.removed,
			if instance then fullName(instance) elseif type(item) == "string" then item else "[Unavailable instance]"
		)
	end

	local roots = {}
	for id, virtualInstance in patch.added do
		check()
		summary.counts.added += 1
		if patch.added[virtualInstance.Parent] == nil then
			table.insert(roots, id)
		end
	end
	table.sort(roots)
	summary.counts.addedRoots = #roots
	for index = offset + 1, math.min(#roots, offset + limit) do
		table.insert(summary.added, addedPath(patch, instanceMap, roots[index], check, fullName))
	end

	for index = offset + 1, math.min(#patch.updated, offset + limit) do
		check()
		local update = patch.updated[index]
		local instance = instanceMap.fromIds[update.id]
		table.insert(summary.updated, {
			path = if instance
				then fullName(instance)
				elseif type(update.id) == "string" then update.id
				else "[Unavailable instance]",
			properties = sortedKeys(update.changedProperties or {}, check),
			changedName = update.changedName,
			changedParent = update.changedParent,
			changedClassName = update.changedClassName,
		})
	end

	local largest = math.max(summary.counts.removed, summary.counts.addedRoots, summary.counts.updated)
	summary.hasMore = offset + limit < largest
	summary.nextOffset = if summary.hasMore and limit > 0 then offset + limit else nil
	summary.complete = offset == 0 and not summary.hasMore
	for instance in observed do
		check(instance)
	end
	check()
	return summary
end
