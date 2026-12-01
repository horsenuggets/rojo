return function()
	local App = require(script.Parent)({}).component
	local Plugin = script:FindFirstAncestor("Rojo").Plugin
	local ApiContext = require(Plugin.ApiContext)
	local PatchSet = require(Plugin.PatchSet)
	local Promise = require(script:FindFirstAncestor("Rojo").Packages.Promise)
	local ServeSession = require(Plugin.ServeSession)

	local function confirmDraft(session)
		local patch = PatchSet.newEmpty()
		patch.added.NEW = { ClassName = "Folder", Name = "Unsaved" }
		local patchTree = require(Plugin.PatchTree)
		local oldBuild = patchTree.build
		patchTree.build = function()
			return {}
		end
		local ok, decision = pcall(session.confirm, {}, patch, { projectName = "Fixture" })
		patchTree.build = oldBuild
		assert(ok, tostring(decision))
		return decision
	end

	local function withSessions(test)
		local oldApiNew, oldSessionNew = ApiContext.new, ServeSession.new
		local sessions = {}
		ApiContext.new = function()
			return {
				__sessionId = "old",
				connect = function()
					return Promise.resolve({ projectName = "Fixture", sessionId = "new" })
				end,
				disconnect = function() end,
			}
		end
		ServeSession.new = function()
			local session = {}
			for _, name in { "hookPrecommit", "hookPostcommit" } do
				session[name] = function()
					return function() end
				end
			end
			session.setSyncResultCallback = function() end
			session.setUpdateLoadingTextCallback = function() end
			session.onStatusChanged = function(_, callback)
				session.status = callback
			end
			session.setConfirmCallback = function(_, callback)
				session.confirm = callback
			end
			session.start = function() end
			session.stop = function()
				session.status(ServeSession.Status.Disconnected)
			end
			table.insert(sessions, session)
			return session
		end
		local app = setmetatable({
			knownProjects = {},
			liveEditConnection = { host = "localhost", port = "34901" },
			sessionGeneration = 0,
			confirmationEvent = {
				Wait = function()
					return "Abort"
				end,
			},
			claimSyncLock = function()
				return true
			end,
			getHostAndPort = function()
				return "localhost", "34901"
			end,
			isAutoConnectPlaytestServerAvailable = function()
				return false
			end,
			addNotification = function() end,
			clearRunningConnectionInfo = function() end,
			releaseSyncLock = function() end,
			setPriorSyncInfo = function() end,
			setRunningConnectionInfo = function() end,
			setState = function() end,
		}, { __index = App })
		local ok, problem = pcall(test, app, sessions)
		app:endSession()
		ApiContext.new, ServeSession.new = oldApiNew, oldSessionNew
		assert(ok, tostring(problem))
	end

	for _, autoConnectPlaytest in { false, true } do
		it(`should review recovery drafts with playtest auto-connect set to {autoConnectPlaytest}`, function()
			withSessions(function(app, sessions)
				app.isAutoConnectPlaytestServerAvailable = function()
					return autoConnectPlaytest
				end
				app:startSession()
				sessions[1].status(ServeSession.Status.Connected, "Fixture")
				sessions[1].status(ServeSession.Status.Disconnected, "Server changed ID")
				local deadline = os.clock() + 5
				while #sessions < 2 and os.clock() < deadline do
					task.wait()
				end
				expect(#sessions).to.equal(2)
				expect(confirmDraft(sessions[2])).to.equal("Abort")
				expect(sessions[2].confirm({}, PatchSet.newEmpty(), {})).to.equal("Accept")
			end)
		end)
	end

	for _, autoConnectPlaytest in { false, true } do
		it(`should review manual recovery retries with playtest auto-connect set to {autoConnectPlaytest}`, function()
			for _, disconnectFirst in { false, true } do
				withSessions(function(app, sessions)
					app.isAutoConnectPlaytestServerAvailable = function()
						return autoConnectPlaytest
					end
					app:startSession()
					sessions[1].status(ServeSession.Status.Connected, "Fixture")
					sessions[1].status(ServeSession.Status.Disconnected, "Server changed ID")
					if disconnectFirst then
						app:endSession()
					end
					app:startSession()
					expect(confirmDraft(sessions[2])).to.equal("Abort")
					expect(sessions[2].confirm({}, PatchSet.newEmpty(), {})).to.equal("Accept")
				end)
			end
		end)
	end

	it("should retain recovery identity and budget after a failed replacement handshake", function()
		withSessions(function(app, sessions)
			app:startSession()
			sessions[1].status(ServeSession.Status.Connected, "Fixture")
			sessions[1].status(ServeSession.Status.Disconnected, "Server changed ID")
			local deadline = os.clock() + 5
			while #sessions < 2 and os.clock() < deadline do
				task.wait()
			end
			expect(#sessions).to.equal(2)
			local recovery = app.liveEditRecovery
			recovery.remainingProbes = 1
			sessions[2].status(ServeSession.Status.Disconnected, "The initial read failed")
			deadline = os.clock() + 5
			while #sessions < 3 and os.clock() < deadline do
				task.wait()
			end
			expect(#sessions).to.equal(3)
			expect(app.liveEditRecovery).to.equal(recovery)
			expect(recovery.remainingProbes).to.equal(0)
			expect(confirmDraft(sessions[3])).to.equal("Abort")
			sessions[3].status(ServeSession.Status.Connected, "Fixture")
			expect(app.liveEditRecovery).to.equal(nil)
		end)
	end)

	it("should cancel recovery when the user disconnects and leave manual places alone", function()
		for _, marked in { false, true } do
			withSessions(function(app, sessions)
				if not marked then
					app.liveEditConnection = nil
				end
				app:startSession()
				sessions[1].status(ServeSession.Status.Connected, "Fixture")
				sessions[1].status(ServeSession.Status.Disconnected, "Server changed ID")
				app:endSession()
				task.wait()
				expect(#sessions).to.equal(1)
			end)
		end
	end)

	it("should not show sync reminders for the fork", function()
		expect(App.checkSyncReminder({})).to.equal(nil)
		expect(App.startSyncReminderPolling({})).to.equal(nil)
		expect(App.sendSyncReminder({}, "Test", {})).to.equal(nil)
	end)

	-- Only the session the place was built for gets the live edit behavior, so a
	-- manual session to another project keeps the user's settings and confirmation.
	it("should only treat the marked endpoint as live edit", function()
		local marked = {
			liveEditConnection = {
				host = "localhost",
				port = "34901",
			},
		}
		expect(App.isLiveEditEndpoint(marked, "localhost", "34901")).to.equal(true)
		expect(App.isLiveEditEndpoint(marked, "localhost", 34901)).to.equal(true)
		expect(App.isLiveEditEndpoint(marked, "localhost", "34872")).to.equal(false)
		expect(App.isLiveEditEndpoint(marked, "127.0.0.1", "34901")).to.equal(false)
		expect(App.isLiveEditEndpoint({}, "localhost", "34901")).to.equal(false)
	end)

	-- A bare host and its "http://" spelling reach the same server, in either
	-- the marker or the session. HTTPS is a different endpoint.
	it("should treat an http prefix as the same live edit host", function()
		for _, markerHost in { "localhost", "http://localhost" } do
			local marked = {
				liveEditConnection = {
					host = markerHost,
					port = "34901",
				},
			}
			expect(App.isLiveEditEndpoint(marked, "localhost", "34901")).to.equal(true)
			expect(App.isLiveEditEndpoint(marked, "http://localhost", "34901")).to.equal(true)
			expect(App.isLiveEditEndpoint(marked, "https://localhost", "34901")).to.equal(false)
			expect(App.isLiveEditEndpoint(marked, "http://127.0.0.1", "34901")).to.equal(false)
			expect(App.isLiveEditEndpoint(marked, "http://localhost", "34872")).to.equal(false)
		end
	end)

	-- Hosts are compared as the URLs a session connects to, so stripping a prefix
	-- from a doubled scheme must not turn it into a different, real endpoint.
	it("should not match a doubled scheme with the endpoint inside it", function()
		local marked = {
			liveEditConnection = {
				host = "http://https://localhost",
				port = "34901",
			},
		}
		expect(App.isLiveEditEndpoint(marked, "https://localhost", "34901")).to.equal(false)
		expect(App.isLiveEditEndpoint(marked, "http://https://localhost", "34901")).to.equal(true)

		local secure = {
			liveEditConnection = {
				host = "https://localhost",
				port = "34901",
			},
		}
		expect(App.isLiveEditEndpoint(secure, "https://localhost", "34901")).to.equal(true)
		expect(App.isLiveEditEndpoint(secure, "localhost", "34901")).to.equal(false)
	end)
end
