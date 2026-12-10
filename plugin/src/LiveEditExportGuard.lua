--[[
	Tells whether a live edit place may still hold exactly what the server exported.

	The first connect skips the full diff only while nothing has edited the place since
	it loaded, because an edit made before the session observes the place would neither
	be sent nor reverted. Studio's undo history starts empty when a place opens, and
	every edit made through its tools, the command bar or a recording plugin adds to it,
	while values Studio settles on load don't. Unrecorded plugin writes join the next
	recorded change, so they never hide one. The script editor keeps its own history,
	so typing in a script document is watched separately.
]]

local LiveEditExportGuard = {}
LiveEditExportGuard.__index = LiveEditExportGuard

function LiveEditExportGuard.start(changeHistory, scriptEditor)
	local self = setmetatable({
		__changeHistory = changeHistory,
		__typed = false,
	}, LiveEditExportGuard)
	self.__connection = scriptEditor.TextDocumentDidChange:Connect(function(document)
		if not document:IsCommandBar() then
			self.__typed = true
		end
	end)
	return self
end

function LiveEditExportGuard:isPristine()
	local canUndo = self.__changeHistory:GetCanUndo()
	return self.__connection ~= nil and not self.__typed and not canUndo
end

function LiveEditExportGuard:stop()
	if self.__connection ~= nil then
		self.__connection:Disconnect()
		self.__connection = nil
	end
end

return LiveEditExportGuard
