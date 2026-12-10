return function()
	local LiveEditExportGuard = require(script.Parent.LiveEditExportGuard)

	local function fixture()
		local control = { canUndo = false }
		local changed = Instance.new("BindableEvent")
		local changeHistory = {
			GetCanUndo = function()
				return control.canUndo, if control.canUndo then "Edit" else nil
			end,
		}
		local scriptEditor = { TextDocumentDidChange = changed.Event }
		control.type = function(isCommandBar)
			changed:Fire({
				IsCommandBar = function()
					return isCommandBar
				end,
			})
		end
		return LiveEditExportGuard.start(changeHistory, scriptEditor), control, changed
	end

	it("should stay pristine until something edits the place", function()
		local guard, _, changed = fixture()
		expect(guard:isPristine()).to.equal(true)
		guard:stop()
		changed:Destroy()
	end)

	it("should notice recorded edits", function()
		local guard, control, changed = fixture()
		control.canUndo = true
		expect(guard:isPristine()).to.equal(false)
		guard:stop()
		changed:Destroy()
	end)

	it("should notice typing in scripts but not in the command bar", function()
		local guard, control, changed = fixture()
		control.type(true)
		expect(guard:isPristine()).to.equal(true)
		control.type(false)
		expect(guard:isPristine()).to.equal(false)
		guard:stop()
		changed:Destroy()
	end)

	it("should stop vouching once stopped", function()
		-- Nothing is watched anymore, so a stopped guard can't tell what happened since.
		local guard, _, changed = fixture()
		guard:stop()
		guard:stop()
		expect(guard:isPristine()).to.equal(false)
		changed:Destroy()
	end)
end
