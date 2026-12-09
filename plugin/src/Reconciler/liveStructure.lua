--[[
	The names, parents and children that hydration and diffing match against. This
	reads them straight from Studio; a connecting session passes a snapshot instead,
	so edits made while the walk yields can't change what it matches.
]]

return {
	children = function(instance)
		return instance:GetChildren()
	end,
	name = function(instance)
		return instance.Name
	end,
	parent = function(instance)
		return instance.Parent
	end,
}
