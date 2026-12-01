return function()
	const reconnect = require(script.Parent.LiveEditReconnect)

	const function fixture()
		const previous = { projectName = "Fixture", sessionId = "old" }
		const counts = { reads = 0, waits = 0, connects = 0 }
		const actions = {
			connect = function(info)
				counts.identity = info
				counts.connects += 1
			end,
			isCurrent = function()
				return true
			end,
			read = function()
				counts.reads += 1
				return { projectName = "Fixture", sessionId = "new" }
			end,
			wait = function()
				counts.waits += 1
			end,
		}
		return previous, actions, counts
	end

	it("should reconnect only to the same project with a new session identity", function()
		for _, projectName in { "Fixture", "Other" } do
			for _, sessionId in { "old", "new" } do
				const previous, actions, counts = fixture()
				actions.read = function()
					counts.reads += 1
					return { projectName = projectName, sessionId = sessionId }
				end
				const result = reconnect(previous, actions)
				const expected = if projectName ~= "Fixture"
					then "ChangedProject"
					elseif sessionId == "new" then "Reconnected"
					else "Exhausted"
				expect(result).to.equal(expected)
				expect(counts.connects).to.equal(if expected == "Reconnected" then 1 else 0)
			end
		end
	end)

	it("should wait through an unavailable server without spinning or retrying forever", function()
		const previous, actions, counts = fixture()
		actions.read = function()
			counts.reads += 1
			return nil
		end
		expect(reconnect(previous, actions)).to.equal("Exhausted")
		expect(counts.reads).to.equal(60)
		expect(counts.waits).to.equal(60)
		expect(counts.connects).to.equal(0)
	end)

	it("should share the remaining probe budget across replacement attempts", function()
		const previous, actions, counts = fixture()
		expect(reconnect(previous, actions)).to.equal("Reconnected")
		expect(previous.remainingProbes).to.equal(59)
		actions.read = function()
			counts.reads += 1
			return nil
		end
		expect(reconnect(previous, actions)).to.equal("Exhausted")
		expect(counts.reads).to.equal(60)
		expect(counts.connects).to.equal(1)
		expect(previous.remainingProbes).to.equal(0)
	end)

	it("should reconnect once after the replacement becomes available", function()
		const previous, actions, counts = fixture()
		actions.read = function()
			counts.reads += 1
			return if counts.reads < 3 then nil else { projectName = "Fixture", sessionId = "new" }
		end
		expect(reconnect(previous, actions)).to.equal("Reconnected")
		expect(counts.waits).to.equal(3)
		expect(counts.connects).to.equal(1)
		expect(counts.identity.projectName).to.equal("Fixture")
		expect(counts.identity.sessionId).to.equal("new")
	end)

	it("should cancel before waiting, during the delay, or during a probe", function()
		for _, phase in { "before", "wait", "read" } do
			const previous, actions, counts = fixture()
			local current = phase ~= "before"
			actions.isCurrent = function()
				return current
			end
			const wait = actions.wait
			actions.wait = function()
				wait()
				if phase == "wait" then
					current = false
				end
			end
			const read = actions.read
			actions.read = function()
				current = false
				return read()
			end
			expect(reconnect(previous, actions)).to.equal("Cancelled")
			expect(counts.connects).to.equal(0)
			expect(counts.reads).to.equal(if phase == "read" then 1 else 0)
		end
	end)
end
