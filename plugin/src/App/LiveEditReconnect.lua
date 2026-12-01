--[[
	Waits for a marked live-edit server to return with a new session identity.
	The caller owns cancellation and I/O. An unchanged server cannot turn a sync
	error into a reconnect loop, and an unrelated project is never adopted.
]]

const MAX_PROBES = 60

return function(previous, actions)
	assert(type(previous.sessionId) == "string", "The previous session ID must be a string.")
	assert(type(previous.projectName) == "string", "The previous project name must be a string.")
	assert(type(actions.connect) == "function", "The connect action must be a function.")
	assert(type(actions.isCurrent) == "function", "The current-session check must be a function.")
	assert(type(actions.read) == "function", "The server probe must be a function.")
	assert(type(actions.wait) == "function", "The retry wait action must be a function.")

	if previous.remainingProbes == nil then
		previous.remainingProbes = MAX_PROBES
	end
	while previous.remainingProbes > 0 do
		if not actions.isCurrent() then
			return "Cancelled"
		end
		actions.wait()
		if not actions.isCurrent() then
			return "Cancelled"
		end
		previous.remainingProbes -= 1
		const info = actions.read()
		if not actions.isCurrent() then
			return "Cancelled"
		end
		if info ~= nil then
			if info.projectName ~= previous.projectName then
				return "ChangedProject"
			end
			if info.sessionId ~= previous.sessionId then
				actions.connect(info)
				return "Reconnected"
			end
		end
	end
	return "Exhausted"
end
