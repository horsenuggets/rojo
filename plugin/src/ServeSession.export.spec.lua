--[[

ServeSession.export.spec

Drives the initial sync of a live edit place that names the cursor it was exported at.
The network and the reconciler are replaced, so each test controls which instances
hydration finds and observes which reads, diffs and patches the session chooses.

--]]

return function()
	local ServeSession = require(script.Parent.ServeSession)
	local Promise = require(script.Parent.Parent.Packages.Promise)
	local SourceHistory = require(script.Parent.SourceHistory)

	local EXPORT_CURSOR = 5

	local function structure()
		return {
			ROOT = { Name = "Game", ClassName = "DataModel", Children = { "FILE", "MODEL" } },
			FILE = { Name = "File", ClassName = "ModuleScript", Children = {}, HasSource = true },
			MODEL = { Name = "Model", ClassName = "Script", Children = {} },
		}
	end

	local function fixture(options)
		options = options or {}
		local control = {
			reads = 0,
			structureReads = 0,
			diffs = 0,
			hydrates = 0,
			applied = {},
			cursors = {},
			mapStops = 0,
			instances = {
				ROOT = Instance.new("Folder"),
				FILE = Instance.new("ModuleScript"),
				MODEL = Instance.new("Script"),
			},
			missing = options.missing,
			edited = options.edited,
			guardStops = 0,
		}
		-- Stands in for LiveEditExportGuard, whose own spec covers what counts as an edit.
		local guard = {
			isPristine = function()
				return not control.edited
			end,
			stop = function()
				control.guardStops += 1
			end,
		}
		local session
		session = setmetatable({
			__syncDirection = "bidirectional",
			__twoWaySync = true,
			__connections = {},
			__liveEditMarker = { host = "localhost", port = "34872", sessionId = "SESSION" },
			__liveEditExport = { cursor = EXPORT_CURSOR, guard = guard },
			__updateLoadingText = function() end,
			__sourceHistory = SourceHistory.new({
				Clock = function()
					return 0
				end,
				Horizon = 10,
				MaxBytes = 8192,
				MaxEntries = 32,
			}),
			__sourceDrafts = {},
			__sourceRevisions = {},
			__sourceBaselines = setmetatable({}, { __mode = "k" }),
			__sourcePendingCounts = setmetatable({}, { __mode = "k" }),
			__remoteSources = {},
			__instanceMap = {
				fromIds = {},
				fromInstances = {},
				stop = function(self)
					control.mapStops += 1
					table.clear(self.fromIds)
					table.clear(self.fromInstances)
				end,
			},
			__apiContext = {
				read = function()
					control.reads += 1
					return Promise.resolve({ messageCursor = options.readCursor or 9, instances = structure() })
				end,
				readStructure = function()
					control.structureReads += 1
					return Promise.resolve({
						messageCursor = options.structureCursor or EXPORT_CURSOR,
						instances = structure(),
					})
				end,
				setMessageCursor = function(_, cursor)
					table.insert(control.cursors, cursor)
				end,
				getMessageCursor = function()
					return control.cursors[#control.cursors] or 0
				end,
			},
			__reconciler = {
				hydrate = function(_, instances, _, _, step, recorded)
					control.hydrates += 1
					control.hydratedWith = recorded
					local map = session.__instanceMap
					for id in instances do
						if id ~= control.missing then
							map.fromIds[id] = control.instances[id]
							map.fromInstances[control.instances[id]] = id
						end
					end
					step()
				end,
				diff = function()
					control.diffs += 1
					return true, { added = {}, updated = {}, removed = {} }
				end,
				hydratedAll = function()
					return control.missing == nil
				end,
			},
			__applyPatch = function(_, patch, cursor)
				table.insert(control.applied, { patch = patch, cursor = cursor })
				return Promise.resolve()
			end,
		}, ServeSession)
		return session, control
	end

	local function sync(session)
		local ok, problem = session:__initialSync({ rootInstanceId = "ROOT", sessionId = "SESSION" }):await()
		assert(ok, tostring(problem))
	end

	local function destroy(control)
		for _, instance in control.instances do
			instance:Destroy()
		end
	end

	it("should map an exported place from its structure without reading or diffing values", function()
		local session, control = fixture()
		sync(session)
		expect(control.structureReads).to.equal(1)
		expect(control.reads).to.equal(0)
		expect(control.diffs).to.equal(0)
		expect(#control.applied).to.equal(1)
		expect(next(control.applied[1].patch.added)).to.equal(nil)
		expect(#control.applied[1].patch.updated).to.equal(0)
		expect(#control.applied[1].patch.removed).to.equal(0)
		expect(control.applied[1].cursor).to.equal(EXPORT_CURSOR)
		expect(control.cursors[1]).to.equal(EXPORT_CURSOR)
		-- Only a served Source can anchor a baseline the server is able to resolve.
		expect(session.__sourceBaselines[control.instances.FILE].Cursor).to.equal(EXPORT_CURSOR)
		expect(session.__sourceBaselines[control.instances.MODEL]).to.equal(nil)
		expect(session.__liveEditExport).to.equal(nil)
		expect(control.guardStops).to.equal(1)
		destroy(control)
	end)

	-- Each condition alone must be able to deny the shortcut.
	for condition, deny in
		{
			["no export cursor"] = function(session)
				session.__liveEditExport = nil
			end,
			["another server session"] = function(session)
				session.__liveEditMarker.sessionId = "OTHER"
			end,
			["a protected forward sync"] = function(session)
				session.__forwardSyncPolicy = { Raw = {} }
				session.__beginForwardPreview = function() end
				session.__checkForwardPreview = function() end
				session.__clearForwardPreview = function() end
				session.__validateForwardPatch = function() end
				session.__userConfirmCallback = function()
					return "Accept"
				end
			end,
		}
	do
		it(`should read and diff the whole tree with {condition}`, function()
			local session, control = fixture()
			deny(session)
			sync(session)
			expect(control.structureReads).to.equal(0)
			expect(control.reads).to.equal(1)
			expect(control.diffs).to.equal(1)
			-- An unused guard stops right away instead of watching for the whole session.
			expect(control.guardStops).to.equal(if condition == "no export cursor" then 0 else 1)
			destroy(control)
		end)
	end

	it("should rematch and diff in full when the place was edited before hydration", function()
		local session, control = fixture({ edited = true })
		sync(session)
		expect(control.structureReads).to.equal(1)
		expect(control.mapStops).to.equal(1)
		expect(control.reads).to.equal(1)
		expect(control.diffs).to.equal(1)
		-- The exported Source is never granted as a baseline for a script that may have
		-- been typed into. Only the full path's comparison against served Source can.
		expect(session.__sourceBaselines[control.instances.FILE]).to.equal(nil)
		expect(control.guardStops).to.equal(1)
		destroy(control)
	end)

	it("should accept the export the App hands a new session", function()
		local stops = 0
		local guard = {
			stop = function()
				stops += 1
			end,
		}
		local session = ServeSession.new({
			apiContext = { disconnect = function() end },
			twoWaySync = true,
			liveEditExport = { cursor = EXPORT_CURSOR, guard = guard },
		})
		expect(session.__liveEditExport.cursor).to.equal(EXPORT_CURSOR)
		-- Destroyed before connecting, so the session never consumed the guard itself.
		session:destroy()
		expect(stops).to.equal(1)
	end)

	it("should stop an unconsumed export guard when the session stops", function()
		local session, control = fixture()
		session.__status = ServeSession.Status.Connecting
		session.__apiContext.disconnect = function() end
		session.__instanceMap.stop = function() end
		session.__changeBatcher = { stop = function() end }
		session.__writeTickets = {}
		session:__stopInternal()
		expect(control.guardStops).to.equal(1)
		expect(session.__liveEditExport).to.equal(nil)
		destroy(control)
	end)

	it("should read and diff the whole tree when the server changed after the export", function()
		local session, control = fixture({ structureCursor = EXPORT_CURSOR + 1, readCursor = EXPORT_CURSOR + 2 })
		sync(session)
		expect(control.structureReads).to.equal(1)
		expect(control.reads).to.equal(1)
		expect(control.diffs).to.equal(1)
		-- The stale structure never set a cursor or mapped anything.
		expect(#control.cursors).to.equal(1)
		expect(control.cursors[1]).to.equal(EXPORT_CURSOR + 2)
		expect(control.mapStops).to.equal(0)
		destroy(control)
	end)

	it("should rematch from scratch when Studio lacks an exported instance", function()
		local session, control = fixture({ missing = "FILE" })
		local recorded = {}
		session.__connectingEdits = {
			structure = function()
				return recorded
			end,
			stop = function() end,
			finish = function()
				return {}
			end,
		}
		sync(session)
		expect(control.structureReads).to.equal(1)
		expect(control.mapStops).to.equal(1)
		expect(control.reads).to.equal(1)
		expect(control.hydrates).to.equal(2)
		expect(control.diffs).to.equal(1)
		-- The retry still matches the place as it was when connecting began, and the
		-- diff it computes is what recreates the missing instance.
		expect(control.hydratedWith).to.equal(recorded)
		expect(session.__connectingEdits).to.equal(nil)
		expect(control.applied[1].cursor).to.equal(9)
		destroy(control)
	end)

	it("should consume the export cursor so a later sync diffs in full", function()
		local session, control = fixture()
		sync(session)
		sync(session)
		expect(control.structureReads).to.equal(1)
		expect(control.reads).to.equal(1)
		expect(control.diffs).to.equal(1)
		destroy(control)
	end)
end
