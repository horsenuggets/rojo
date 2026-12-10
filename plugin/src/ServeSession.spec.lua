return function()
	local ServeSession = require(script.Parent.ServeSession)
	local Promise = require(script.Parent.Parent.Packages.Promise)
	local SourceHistory = require(script.Parent.SourceHistory)

	local function sessionState(fields, class)
		if fields.__instanceMap ~= nil and fields.__instanceMap.captureStructuralChanges == nil then
			-- These fixtures replace the instance-observation boundary with plain maps.
			fields.__instanceMap.captureStructuralChanges = function() end
		end
		if fields.__apiContext ~= nil and fields.__apiContext.getMessageCursor == nil then
			fields.__apiContext.getMessageCursor = function()
				return 0
			end
		end
		fields.__sourceHistory = SourceHistory.new({
			Clock = function()
				return 0
			end,
			Horizon = 10,
			MaxBytes = 8192,
			MaxEntries = 32,
		})
		fields.__sourceDrafts = {}
		fields.__sourceRevisions = {}
		fields.__sourcePublicationCursors = setmetatable({}, { __mode = "k" })
		fields.__sourceBaselines = setmetatable({}, { __mode = "k" })
		fields.__sourcePendingCounts = setmetatable({}, { __mode = "k" })
		fields.__remoteSources = {}
		fields.__sourceApplyBatches = setmetatable({}, { __mode = "k" })
		return setmetatable(fields, class)
	end

	local function startupSession()
		local control = { info = {}, sync = {}, connected = 0, sockets = 0, appliedIds = 0 }
		local function pending(list)
			return Promise.new(function(resolve, reject)
				table.insert(list, { resolve = resolve, reject = reject })
			end)
		end
		local session = sessionState({
			__twoWaySync = true,
			__status = ServeSession.Status.NotStarted,
			__connections = {},
			__instanceMap = {
				stop = function() end,
				__isGameRunning = function()
					return control.running == true
				end,
			},
			__changeBatcher = { stop = function() end },
			__apiContext = {
				connect = function()
					return pending(control.info)
				end,
				disconnect = function() end,
				connectWebSocket = function()
					control.sockets += 1
					return Promise.resolve()
				end,
			},
			__initialSync = function()
				return pending(control.sync)
			end,
			__applyGameAndPlaceId = function()
				control.appliedIds += 1
			end,
			__updateLoadingText = function() end,
			__statusChangedCallback = function(status)
				if status == ServeSession.Status.Connected then
					control.connected += 1
				end
			end,
		}, ServeSession)
		control.answerInfo = function(index)
			control.info[index].resolve({ projectName = "StartupTest", rootInstanceId = "ROOT" })
		end
		return session, control
	end

	it("should refuse a protected preview after managed edits or a moved removal target", function()
		local root = Instance.new("Folder")
		local child = Instance.new("Folder")
		child.Parent = root
		local policy = require(script.Parent.ForwardSyncPolicy).new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		local session = sessionState({
			__twoWaySync = false,
			__forwardSyncPolicy = policy,
			__instanceMap = { fromIds = {}, fromInstances = {} },
			__connections = {},
		}, ServeSession)
		local patch = { added = {}, updated = {}, removed = { child } }
		local preview = session:__beginForwardPreview(patch)
		session:__checkForwardPreview(preview)
		session:__onInstanceChanged(root, "Name")
		expect(function()
			session:__checkForwardPreview(preview)
		end).to.throw()
		session:__clearForwardPreview(preview)
		preview = session:__beginForwardPreview(patch)
		child.Parent = nil
		expect(function()
			session:__checkForwardPreview(preview)
		end).to.throw()
		session:__clearForwardPreview(preview)
		child:Destroy()
		root:Destroy()
	end)

	it("should pass original preview evidence into confirmation without recapturing it", function()
		local root = Instance.new("Folder")
		local policy = require(script.Parent.ForwardSyncPolicy).new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		local session = sessionState({
			__connections = {},
			__syncDirection = "fs-to-studio",
			__forwardSyncPolicy = policy,
			__instanceMap = { fromIds = {}, fromInstances = {} },
			__updateLoadingText = function() end,
			__reconciler = {
				hydrate = function() end,
				diff = function()
					return true, { added = {}, updated = {}, removed = {} }
				end,
			},
			__apiContext = {
				read = function()
					return Promise.resolve({ messageCursor = 1, instances = {} })
				end,
				setMessageCursor = function() end,
			},
		}, ServeSession)
		local called = false
		session:setConfirmCallback(function(_, _, _, checkAccess)
			called = true
			expect(type(checkAccess)).to.equal("function")
			local preview = session.__forwardPreview
			checkAccess(root)
			checkAccess()
			expect(session.__forwardPreview).to.equal(preview)
			preview.Changed = true
			expect(function()
				checkAccess(root)
			end).to.throw()
			preview.Changed = false
			session:__clearForwardPreview(preview)
			session:__beginForwardPreview({ added = {}, updated = {}, removed = {} })
			expect(function()
				checkAccess(root)
			end).to.throw()
			return "Abort"
		end)
		local success, problem = pcall(function()
			expect(session:__initialSync({ rootInstanceId = "ROOT" }):await()).to.equal(false)
			expect(called).to.equal(true)
		end)
		session:__clearForwardPreview(session.__forwardPreview)
		root:Destroy()
		assert(success, problem)
	end)

	for _, replacement in { false, true } do
		it(
			`should observe untracked descendants of {if replacement then "class replacements" else "removals"} until confirmation ends`,
			function()
				local root = Instance.new("Folder")
				local removed = Instance.new("Folder")
				removed.Parent = root
				local source = Instance.new("ModuleScript")
				source.Parent = removed
				local policy = require(script.Parent.ForwardSyncPolicy).new({
					protocolVersion = 18,
					syncDirection = "fs-to-studio",
					forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
				}, root)
				local session = sessionState({
					__forwardSyncPolicy = policy,
					__instanceMap = { fromIds = if replacement then { REPLACED = removed } else {}, fromInstances = {} },
					__connections = {},
				}, ServeSession)
				local changes = {
					function()
						removed.Name = "RenamedWhileReviewing"
					end,
					function()
						source.Source = 'return "Edited while reviewing, never executed."'
					end,
					function()
						local added = Instance.new("Folder")
						added.Parent = removed
					end,
				}
				for _, change in changes do
					local preview = session:__beginForwardPreview({
						added = {},
						updated = if replacement then { { id = "REPLACED", changedClassName = "Model" } } else {},
						removed = if replacement then {} else { removed },
					})
					session:__checkForwardPreview(preview)
					expect(preview.Observed[removed].Values.Parent).to.equal(root)
					expect(preview.Observed[source].Values.Source).to.equal(source.Source)
					change()
					task.wait()
					expect(function()
						session:__checkForwardPreview(preview)
					end).to.throw()
					session:__clearForwardPreview(preview)
					expect(#preview.Connections).to.equal(0)
					expect(#session.__connections).to.equal(0)
				end
				removed.Name = "ChangedAfterCleanup"
				root:Destroy()
			end
		)
	end

	for _, drift in { "public parent", "Source", "attribute", "descendant", "Color", "replacement Source" } do
		it(`should retain the accepted preview across the first reconciler step before a {drift} edit`, function()
			local Reconciler = require(script.Parent.Reconciler)
			local root = Instance.new("Folder")
			local firstParent = Instance.new("Folder")
			firstParent.Parent = root
			local secondParent = Instance.new("Folder")
			secondParent.Parent = root
			local removed = Instance.new("Folder")
			removed.Parent = firstParent
			local source = Instance.new("ModuleScript")
			source.Source = "return 1"
			source.Parent = removed
			local part
			if drift == "Color" then
				part = Instance.new("Part")
				part.Color = Color3.new(1, 0, 0)
				part.Parent = removed
			end
			local session = ServeSession.new({ apiContext = { disconnect = function() end }, twoWaySync = false })
			local preview
			local success, problem = pcall(function()
				session:__negotiateDirection({
					protocolVersion = 18,
					sessionId = "reviewed-removal-session",
					syncDirection = "fs-to-studio",
					supportedSyncDirections = { "fs-to-studio", "studio-to-fs", "bidirectional" },
					forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
				})
				session.__syncStep = function()
					return function() end
				end
				session.__instanceMap:insert("ROOT", root)
				if drift == "replacement Source" then
					session.__instanceMap:insert("REPLACED", removed)
				end
				local patch = {
					added = {},
					updated = if drift == "replacement Source"
						then { { id = "REPLACED", changedClassName = "Model", changedProperties = {} } }
						else {},
					removed = if drift == "replacement Source" then {} else { removed },
				}
				preview = session:__beginForwardPreview(patch)
				expect(preview.Observed[source].Values.Source).to.equal("return 1")
				session:__checkForwardPreview(preview)
				if part ~= nil then
					expect(preview.Observed[part].Values.Color).to.equal(Color3.new(1, 0, 0))
				end
				local stepped = false
				local renderGuard
				session:hookPrecommit(function(_, _, checkAccess)
					renderGuard = checkAccess
					expect(type(renderGuard)).to.equal("function")
					renderGuard(source)
					expect(session.__forwardPreview).to.equal(preview)
				end)
				session.__reconciler.applyPatch = function(
					reconciler,
					acceptedPatch,
					step,
					beginMutation,
					acceptedRemovals
				)
					return Reconciler.applyPatch(reconciler, acceptedPatch, function()
						if not stepped then
							stepped = true
							expect(session.__forwardPreview).to.equal(preview)
							if drift == "public parent" then
								removed.Parent = secondParent
							elseif drift == "Source" or drift == "replacement Source" then
								source.Source = "return 2"
							elseif drift == "attribute" then
								source:SetAttribute("EditedAfterReview", true)
							elseif drift == "Color" then
								part.Color = Color3.new(0, 0, 1)
							else
								Instance.new("Folder").Parent = removed
							end
						end
						step()
					end, beginMutation, acceptedRemovals)
				end
				local applied = pcall(session.__applyPatchNow, session, patch)
				expect(applied).to.equal(false)
				expect(type(renderGuard)).to.equal("function")
				expect(stepped).to.equal(true)
				expect(removed.Parent).to.equal(if drift == "public parent" then secondParent else firstParent)
				expect(source.Parent).to.equal(removed)
				if drift == "Source" or drift == "replacement Source" then
					expect(source.Source).to.equal("return 2")
				elseif drift == "attribute" then
					expect(source:GetAttribute("EditedAfterReview")).to.equal(true)
				elseif drift == "descendant" then
					expect(#removed:GetChildren()).to.equal(2)
				elseif drift == "Color" then
					expect(part.Color).to.equal(Color3.new(0, 0, 1))
				end
				local results = session:getSyncResults()
				expect(#results).to.equal(1)
				expect(results[1].status).to.equal("Failed")
				expect(results[1].result.partial).to.equal(true)
			end)
			session:__clearForwardPreview(preview)
			session:destroy()
			root:Destroy()
			assert(success, problem)
		end)
	end

	it("should reject a protected source-removal request before looking for open documents", function()
		local privateReads = 0
		local root = { Name = "Root" }
		local storage = { Name = "ServerStorage", Parent = root }
		local private = setmetatable({ Name = "Private", Parent = storage }, {
			__index = function()
				privateReads += 1
				error("Protected descendants and properties must not be inspected.")
			end,
		})
		local policy = require(script.Parent.ForwardSyncPolicy).new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = {
				excludedChildren = { { service = "ServerStorage", child = "Private" } },
				requireInitialConfirmation = true,
			},
		}, root)
		local session = sessionState({
			__syncDirection = "fs-to-studio",
			__forwardSyncPolicy = policy,
			__initialSourceRecovery = true,
			__instanceMap = { fromIds = { PRIVATE = private }, fromInstances = {} },
			__hasOpenScriptDocument = function()
				privateReads += 1
				error("A rejected protected patch must not inspect documents.")
			end,
		}, ServeSession)
		expect(function()
			session:__checkpointDisplacedSources({ added = {}, updated = {}, removed = { "PRIVATE" } })
		end).to.throw()
		expect(privateReads).to.equal(0)
	end)

	it("should scan removal parents only once per preview stage, never per walked node", function()
		local root = Instance.new("Folder")
		local removed = {}
		for _ = 1, 8 do
			local target = Instance.new("Folder")
			target.Parent = root
			for _ = 1, 2 do
				local child = Instance.new("Folder")
				child.Parent = target
			end
			table.insert(removed, target)
		end
		local policy = require(script.Parent.ForwardSyncPolicy).new({
			protocolVersion = 18,
			syncDirection = "fs-to-studio",
			forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
		}, root)
		local session = sessionState({
			__forwardSyncPolicy = policy,
			__instanceMap = { fromIds = {}, fromInstances = {} },
			__connections = {},
		}, ServeSession)
		local function step() end
		local preview = session:__beginForwardPreview({ added = {}, updated = {}, removed = {} }, step)
		local scans, parentChecks = 0, 0
		setmetatable(preview.RemovedParents, {
			__iter = function(parents)
				scans += 1
				return function(_, previous)
					local instance, parent = next(parents, previous)
					if instance ~= nil then
						parentChecks += 1
					end
					return instance, parent
				end
			end,
		})
		session:__beginForwardPreview({ added = {}, updated = {}, removed = removed }, step)
		expect(scans).to.equal(0)
		expect(parentChecks).to.equal(0)
		session:__checkForwardPreview(preview, function()
			return 0
		end)
		expect(scans).to.equal(1)
		expect(parentChecks).to.equal(#removed)
		session:__clearForwardPreview(preview)
		expect(#preview.Connections).to.equal(0)
		expect(#session.__connections).to.equal(0)
		root:Destroy()
	end)

	it("should refuse an oversized final parent fence without reading the remaining targets", function()
		local parent = {}
		local parentReads = 0
		local preview = { Changed = false, RemovedParents = {} }
		for _ = 1, 4 do
			local target = setmetatable({}, {
				__index = function(_, key)
					expect(key).to.equal("Parent")
					parentReads += 1
					return parent
				end,
			})
			preview.RemovedParents[target] = parent
		end
		local session = sessionState({ __forwardPreview = preview }, ServeSession)
		local success, problem = pcall(function()
			session:__checkForwardPreview(preview, function()
				-- Two completed engine reads consume the entire non-yielding budget.
				return if parentReads >= 2 then 0.1 else 0
			end)
		end)
		expect(success).to.equal(false)
		expect(string.find(tostring(problem), "verification exceeded its budget", 1, true) ~= nil).to.equal(true)
		expect(parentReads).to.equal(2)
	end)

	for _, boundary in { "walk step", "document lookup", "editor Source", "replacement preview" } do
		it(`should refuse Source discovery after an untracked script becomes private at the {boundary}`, function()
			local privateReads, documentReads, sourceReads = 0, 0, 0
			local moved = false
			local root = { Name = "Root" }
			local storage = { Name = "ServerStorage", Parent = root }
			local private = setmetatable({ Name = "Private", Parent = storage }, {
				__index = function()
					privateReads += 1
					error("Private descendants must not be inspected.")
				end,
			})
			local removed = { Name = "Archive", Parent = storage }
			local source = setmetatable({ Name = "Untracked", Parent = removed }, {
				__index = function(_, key)
					if moved then
						privateReads += 1
						error("Private IsA and Source access is forbidden.")
					end
					assert(key == "Source", "Unexpected script inspection.")
					return "return 1"
				end,
			})
			function removed:IsA()
				return false
			end
			function removed:GetChildren()
				return { source }
			end
			function source:IsA(className)
				if moved then
					privateReads += 1
					error("Private IsA inspection is forbidden.")
				end
				return className == "LuaSourceContainer"
			end
			local policy = require(script.Parent.ForwardSyncPolicy).new({
				protocolVersion = 18,
				syncDirection = "fs-to-studio",
				forwardSyncPolicy = {
					excludedChildren = { { service = "ServerStorage", child = "Private" } },
					requireInitialConfirmation = true,
				},
			}, root)
			local parentScans = 0
			local preview = {
				Changed = false,
				RemovedParents = setmetatable({ [removed] = storage }, {
					__iter = function()
						parentScans += 1
						error("Source discovery must not rescan removal parents.")
					end,
				}),
			}
			local function move()
				source.Parent = private
				moved = true
			end
			local stepFactories = 0
			local session = sessionState({
				__syncDirection = "fs-to-studio",
				__forwardSyncPolicy = policy,
				__forwardPreview = preview,
				__initialSourceRecovery = true,
				__instanceMap = { fromIds = { REMOVED = removed }, fromInstances = {} },
				__syncStep = function(self)
					stepFactories += 1
					local discovery = stepFactories == 2
					local steps = 0
					return function()
						steps += 1
						-- The fourth discovery step is inside displacesDocument(child),
						-- after the walk has already admitted the public child.
						if discovery and steps == 4 then
							if boundary == "walk step" then
								move()
								preview.Changed = true
							elseif boundary == "replacement preview" then
								move()
								self.__forwardPreview = { Changed = false }
							end
						end
					end
				end,
				__hasOpenScriptDocument = function(_, instance)
					if moved then
						privateReads += 1
						error("Private document lookup is forbidden.")
					end
					expect(instance).to.equal(source)
					documentReads += 1
					if boundary == "document lookup" then
						move()
					end
					return true
				end,
				__readEditorSource = function(_, instance)
					sourceReads += 1
					local text = instance.Source
					if boundary == "editor Source" then
						move()
					end
					return text
				end,
			}, ServeSession)
			local success = pcall(function()
				session:__checkpointDisplacedSources({ added = {}, updated = {}, removed = { "REMOVED" } })
			end)
			expect(success).to.equal(false)
			expect(moved).to.equal(true)
			expect(privateReads).to.equal(0)
			expect(parentScans).to.equal(0)
			expect(documentReads).to.equal(
				if boundary == "walk step" or boundary == "replacement preview" then 0 else 1
			)
			expect(sourceReads).to.equal(if boundary == "editor Source" then 1 else 0)
		end)
	end

	it("should fully tear down protected sessions instead of retaining hidden resume state", function()
		for _, staleKey in { false, true } do
			local disconnected = 0
			local session = ServeSession.new({
				apiContext = {
					getBaseUrl = function()
						return "http://localhost:12345"
					end,
					disconnect = function()
						disconnected += 1
					end,
				},
				twoWaySync = false,
				liveEditMarker = {
					host = "localhost",
					port = "12345",
					sessionId = "protected-session",
					direction = "fs-to-studio",
				},
			})
			local root = Instance.new("Folder")
			local document = Instance.new("ModuleScript")
			document.Source = "return 'retained draft'"
			document.Parent = root
			local success, problem = pcall(function()
				session:__negotiateDirection({
					protocolVersion = 18,
					sessionId = "protected-session",
					syncDirection = "fs-to-studio",
					supportedSyncDirections = { "fs-to-studio", "studio-to-fs", "bidirectional" },
					forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
				})
				expect(session.__resumeKey).to.equal(nil)
				expect(session:getResumeKey()).to.equal(nil)
				session.__instanceMap:insert("DOCUMENT", document)
				expect(session.__instanceMap:getSourceRevision(document) ~= nil).to.equal(true)
				local connections = table.clone(session.__connections)
				if staleKey then
					-- Teardown must also reject internal state left by older negotiation.
					session.__resumeKey = "hidden-resume-key"
				end
				session:stop()
				expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
				expect(session.__resumeKey).to.equal(nil)
				expect(session.__suspended).to.equal(nil)
				expect(session.__changeBatcher.__stopped).to.equal(true)
				expect(session.__changeBatcher.__renderSteppedConnection.Connected).to.equal(false)
				expect(next(session.__instanceMap.fromIds)).to.equal(nil)
				expect(session.__instanceMap:getSourceRevision(document)).to.equal(nil)
				expect(#session.__connections).to.equal(0)
				for _, connection in connections do
					expect(connection.Connected).to.equal(false)
				end
				expect(disconnected).to.equal(1)
				expect(document.Parent).to.equal(root)
				expect(document.Source).to.equal("return 'retained draft'")
				expect(function()
					session:resume(session.__apiContext, session.__liveEditMarker)
				end).to.throw()
			end)
			session:destroy()
			root:Destroy()
			assert(success, problem)
		end
	end)

	it("should preserve healthy startup through initial sync and the socket", function()
		local session, control = startupSession()
		session:start()
		expect(session:getStatus()).to.equal(ServeSession.Status.Connecting)
		control.answerInfo(1)
		expect(#control.sync).to.equal(1)
		expect(control.connected).to.equal(0)
		control.sync[1].resolve()
		expect(control.connected).to.equal(1)
		expect(control.appliedIds).to.equal(1)
		expect(control.sockets).to.equal(1)
		session:stop()
	end)

	-- Recording scans the whole place, so it waits for the negotiated direction, and a
	-- running playtest's simulation must never come back as edits to write.
	it("should record connecting edits only for a negotiated two-way session outside playtests", function()
		for _, case in { "twoWay", "readOnly", "running" } do
			local session, control = startupSession()
			control.running = case == "running"
			session.__twoWaySync = case ~= "readOnly"
			session:start()
			expect(session.__connectingEdits).to.equal(nil)
			control.answerInfo(1)
			expect(session.__connectingEdits ~= nil).to.equal(case == "twoWay")
			session:stop()
			expect(session.__connectingEdits).to.equal(nil)
		end
	end)

	it("should stop a superseded startup's recorder before starting again", function()
		local session, control = startupSession()
		session:start()
		control.answerInfo(1)
		local superseded = session.__connectingEdits
		session:start()
		expect(superseded.__stopped).to.equal(true)
		expect(session.__connectingEdits).to.equal(nil)
		session:stop()
	end)

	for _, phase in { "info", "sync" } do
		it(`should ignore late startup {phase} success or failure after stopping`, function()
			for _, failed in { false, true } do
				local session, control = startupSession()
				session:start()
				if phase == "sync" then
					control.answerInfo(1)
				end
				session:stop()
				local boundary = if phase == "info" then control.info[1] else control.sync[1]
				if failed then
					boundary.reject("Late transport failure")
				elseif phase == "info" then
					control.answerInfo(1)
				else
					boundary.resolve()
				end
				expect(#control.sync).to.equal(if phase == "info" then 0 else 1)
				expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
				expect(control.connected).to.equal(0)
				expect(control.appliedIds).to.equal(0)
				expect(control.sockets).to.equal(0)
			end
		end)

		it(`should ignore superseded startup {phase} success or failure`, function()
			for _, failed in { false, true } do
				local session, control = startupSession()
				session:start()
				if phase == "sync" then
					control.answerInfo(1)
				end
				session:start()
				local boundary = if phase == "info" then control.info[1] else control.sync[1]
				if failed then
					boundary.reject("Superseded transport failure")
				elseif phase == "info" then
					control.answerInfo(1)
				else
					boundary.resolve()
				end
				expect(session:getStatus()).to.equal(ServeSession.Status.Connecting)
				expect(#control.sync).to.equal(if phase == "info" then 0 else 1)
				expect(control.connected).to.equal(0)
				control.answerInfo(2)
				control.sync[#control.sync].resolve()
				expect(control.connected).to.equal(1)
				expect(control.sockets).to.equal(1)
				session:stop()
			end
		end)
	end

	it("should stop startup before hydration when the initial read answers after disconnect", function()
		local ApiContext = require(script.Parent.ApiContext)
		local Http = require(script.Parent.Parent.Packages.Http)
		local Config = require(script.Parent.Config)
		local originalGet = Http.get
		local session, control = startupSession()
		local api = ApiContext.new("http://localhost")
		session.__apiContext = api
		local answer, httpCancelled, hydrated = nil, false, false
		local success, problem = pcall(function()
			Http.get = function(url)
				if url:find("/api/rojo", 1, true) then
					return Promise.resolve({
						code = 200,
						body = Http.msgpackEncode({
							sessionId = "session",
							serverVersion = "7.7.1",
							protocolVersion = Config.protocolVersion,
							projectName = "StartupTest",
							rootInstanceId = "ROOT",
						}),
					})
				end
				return Promise.new(function(resolve, _, onCancel)
					answer = resolve
					onCancel(function()
						httpCancelled = true
					end)
				end)
			end
			session.__initialSync = ServeSession.__initialSync
			session.__syncStep = function()
				return function() end
			end
			session.__reconciler = {
				hydrate = function()
					hydrated = true
				end,
			}
			api.connectWebSocket = function()
				control.sockets += 1
				return Promise.resolve()
			end
			session:start()
			session:stop()
			answer({
				code = 200,
				body = Http.msgpackEncode({ sessionId = "session", messageCursor = 4, instances = {} }),
			})
			expect(httpCancelled).to.equal(true)
			expect(hydrated).to.equal(false)
			expect(control.connected).to.equal(0)
			expect(control.sockets).to.equal(0)
			expect(api.__sessionId).to.equal("session")
		end)
		session:stop()
		Http.get = originalGet
		assert(success, problem)
	end)

	it("should honor reentrant startup stops from loading and status callbacks", function()
		for _, boundary in { "Connecting", "Loading initial data from server...", "Starting sync loop...", "Connected" } do
			local session, control = startupSession()
			session.__updateLoadingText = function(text)
				if text == boundary then
					session:stop()
				end
			end
			session.__statusChangedCallback = function(status)
				if status == boundary then
					session:stop()
				end
			end
			session:start()
			if #control.info > 0 then
				control.answerInfo(1)
			end
			if #control.sync > 0 then
				control.sync[1].resolve()
			end
			expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
			expect(control.sockets).to.equal(0)
			expect(control.appliedIds).to.equal(0)
			if boundary == "Connecting" then
				expect(#control.info).to.equal(0)
			elseif boundary == "Loading initial data from server..." then
				expect(#control.sync).to.equal(0)
			end
		end
	end)

	local function writeResult(errors, conflicts)
		return {
			messageCursor = 0,
			errors = errors or {},
			accepted = {
				removed_instances = {},
				added_instances = {},
				updated_instances = {},
			},
			conflicts = conflicts or {
				removed_instances = {},
				added_instances = {},
				updated_instances = {},
			},
		}
	end

	local function propertySession(className)
		local control = { cursor = 0, fail = {}, requests = {}, settle = {} }
		local session = ServeSession.new({
			twoWaySync = true,
			apiContext = {
				getMessageCursor = function()
					return control.cursor
				end,
				disconnect = function() end,
				write = function(_self, patch)
					table.insert(control.requests, patch)
					local index = #control.requests
					return Promise.new(function(resolve, reject)
						control.fail[index] = reject
						control.settle[index] = resolve
					end)
				end,
			},
		})
		session.__changeBatcher.__renderSteppedConnection:Disconnect()
		-- These schedules exercise write ordering, so deletions are sent as soon as
		-- they are flushed. Detachment holding has its own tests below.
		session.__changeBatcher.__detachGrace = 0
		session.__instanceMap.onInstanceChanged = nil
		session.__deferredChanges = nil
		local instance = Instance.new(className)
		session.__instanceMap:insert("EDITED", instance)
		return session, instance, control
	end

	local function structuralSession(propertyName)
		local session, instance, control = propertySession("Actor")
		session.__instanceMap.onChildAdded = nil
		local root = Instance.new("Folder")
		local parents = {}
		for _, id in { "PROBE", "DESTINATION", "DISK" } do
			local parent = Instance.new("Folder")
			parent.Name = id
			parent.Parent = root
			parents[id] = parent
			session.__instanceMap:insert(id, parent)
		end
		session.__instanceMap:insert("ROOT", root)
		instance.Parent = session.__instanceMap.fromIds.PROBE
		session.__instanceMap.knownParents[instance] = instance.Parent
		local field = if propertyName == "Parent" then "changedParent" else "changedName"
		control.edit = function(value)
			instance[propertyName] = if propertyName == "Parent" then session.__instanceMap.fromIds[value] else value
			session:__queueChange(instance, propertyName)
			return session.__localPropertyEdits.EDITED and session.__localPropertyEdits.EDITED[propertyName]
		end
		control.expectValue = function(value)
			expect(instance[propertyName]).to.equal(if propertyName == "Parent" then parents[value] else value)
		end
		control.publish = function(value, cursor)
			return session:__applyPatch({
				added = {},
				removed = {},
				updated = { { id = "EDITED", [field] = value, changedProperties = {} } },
			}, cursor)
		end
		control.answer = function(index, cursor, conflicts)
			local result = writeResult(nil, conflicts)
			result.messageCursor = cursor
			control.settle[index](result)
		end
		control.cleanup = function()
			session:stop()
			instance:Destroy()
			root:Destroy()
		end
		return session, instance, control, field
	end

	local function deferredStructuralSession(propertyName)
		local session, instance, control, field = structuralSession(propertyName)
		local map = session.__instanceMap
		for _, connection in map.instancesToSignal[instance] do
			connection:Disconnect()
		end
		map.observedNames[instance] = instance.Name
		map.observedParents[instance] = instance.Parent
		map.__isGameRunning = function()
			return false
		end
		map.onInstanceChanged = function(changed, property)
			session:__onInstanceChanged(changed, property)
		end
		control.assign = function(value)
			instance[propertyName] = if propertyName == "Parent" then map.fromIds[value] else value
		end
		control.deliver = function()
			map:__maybeFireInstanceChanged(instance, propertyName)
		end
		control.edit = function(value)
			control.assign(value)
			control.deliver()
			return session.__localPropertyEdits.EDITED and session.__localPropertyEdits.EDITED[propertyName]
		end
		return session, instance, control, field
	end

	local function forDeferredStructures(run)
		for _, propertyName in { "Parent", "Name" } do
			local session, instance, control, field = deferredStructuralSession(propertyName)
			local success, problem = pcall(run, propertyName, session, instance, control, field)
			control.cleanup()
			assert(success, `The "{propertyName}" schedule failed. {tostring(problem)}`)
		end
	end

	local function sourceRecoverySession()
		local session, instance, control = propertySession("ModuleScript")
		control.text = "return 'draft'"
		control.checkpoints = {}
		session.__readEditorSource = function()
			return control.text
		end
		session.__apiContext.createSourceCheckpoint = function(_, id, source, expectedSource, cursor)
			table.insert(
				control.checkpoints,
				{ id = id, source = source, expectedSource = expectedSource, cursor = cursor }
			)
			return Promise.new(function(resolve, reject)
				control.finishCheckpoint = resolve
				control.failCheckpoint = reject
			end)
		end
		session.__reconciler.applyPatch = function(_, patch)
			for _, update in patch.updated do
				if update.changedProperties.Source then
					control.text = update.changedProperties.Source.String
				end
			end
			return { added = {}, removed = {}, updated = {} }
		end
		return session, instance, control
	end

	local function sourcePublication(text, operation)
		return {
			added = {},
			removed = {},
			updated = { { id = "EDITED", changedProperties = { Source = { String = text } } } },
			sourceOperations = if operation then { EDITED = operation } else nil,
		}
	end

	-- Holds a first write open so later batches queue behind it, as Studio edits do while
	-- an earlier request is in flight. Statuses are what the app turns into notifications.
	local function queuedPartSession()
		local session, part, control = propertySession("Part")
		local instanceMap = session.__instanceMap
		local root = Instance.new("Folder")
		local other = Instance.new("Part")
		instanceMap.onChildAdded = nil
		part.Parent = root
		other.Parent = root
		instanceMap:insert("ROOT", root)
		instanceMap:insert("OTHER", other)
		instanceMap.knownParents[part] = root
		instanceMap.observedParents[part] = root
		control.other = other
		control.statuses = {}
		control.results = {}
		session:setSyncResultCallback(function(status, result)
			table.insert(control.statuses, status)
			table.insert(control.results, result)
		end)
		control.first = session:__writePatch({
			added = {},
			removed = {},
			updated = { { id = "EDITED", changedProperties = { Transparency = { Float32 = 0.5 } } } },
		})
		control.edit = function(instance, width)
			instance.Size = Vector3.new(width, 4, 2)
			session:__queueChange(instance, "Size")
		end
		control.replace = function()
			session:__applyPatch({
				added = {},
				removed = {},
				updated = { { id = "EDITED", changedClassName = "Folder", changedProperties = {} } },
			}, 1)
			control.folder = instanceMap.fromIds.EDITED
			expect(control.folder.ClassName).to.equal("Folder")
		end
		control.remove = function()
			session:__applyPatch({ added = {}, removed = { "EDITED" }, updated = {} }, 2)
			expect(instanceMap.fromIds.EDITED).to.equal(nil)
		end
		control.sentIds = function(index)
			local ids = {}
			for _, update in control.requests[index].updated do
				table.insert(ids, update.id)
			end
			table.sort(ids)
			return table.concat(ids, ",")
		end
		control.cleanup = function()
			session:stop()
			part:Destroy()
			other:Destroy()
			if control.folder ~= nil then
				control.folder:Destroy()
			end
			root:Destroy()
		end
		return session, part, control
	end

	it("should supersede encoded property batches when disk replaces and removes their instance", function()
		local session, part, control = queuedPartSession()
		local success, problem = pcall(function()
			local queued = {}
			for width = 8, 13 do
				control.edit(part, width)
				table.insert(queued, session:flushChanges())
			end
			expect(#control.requests).to.equal(1)
			control.replace()
			control.settle[1](writeResult())
			assert(control.first:await())
			control.remove()
			-- Only the first write was sent. The six Size batches lost their Part before
			-- dispatch, so none of them can come back as a conflict or an unknown instance.
			expect(#control.requests).to.equal(1)
			assert(Promise.all(queued):await())
			expect(table.concat(control.statuses, ",")).to.equal(
				"Saved,Superseded,Superseded,Superseded,Superseded,Superseded,Superseded"
			)
			for index = 2, #control.results do
				local result = control.results[index]
				expect(#result.errors).to.equal(0)
				expect(result.acknowledgement).to.equal(nil)
				expect(result.superseded.updated[1].id).to.equal("EDITED")
			end

			-- Superseded tickets still complete, so a later edit is not stuck behind them.
			control.edit(control.other, 3)
			local later = session:flushChanges()
			expect(#control.requests).to.equal(2)
			expect(control.sentIds(2)).to.equal("OTHER")
			control.settle[2](writeResult())
			assert(later:await())
			expect(control.statuses[#control.statuses]).to.equal("Saved")
		end)
		control.cleanup()
		assert(success, problem)
	end)

	it("should send only the operations whose encoded targets survive until dispatch", function()
		-- Every combination of class replacement, removal, and a surviving neighbor in the
		-- same batch. Only the replaced or removed target's intent may be dropped.
		for row = 0, 7 do
			local replaced, removed, survivor = row % 2 == 1, row // 2 % 2 == 1, row // 4 == 1
			local session, part, control = queuedPartSession()
			local success, problem = pcall(function()
				control.edit(part, 8)
				if survivor then
					control.edit(control.other, 3)
				end
				local queued = session:flushChanges()
				expect(#control.requests).to.equal(1)
				if replaced then
					control.replace()
				end
				if removed then
					control.remove()
				end
				control.settle[1](writeResult())
				assert(control.first:await())

				local stale = replaced or removed
				local expectedIds = {}
				if not stale then
					table.insert(expectedIds, "EDITED")
				end
				if survivor then
					table.insert(expectedIds, "OTHER")
				end
				-- A batch whose every operation was superseded sends no empty request.
				expect(#control.requests).to.equal(if #expectedIds > 0 then 2 else 1)
				if #expectedIds > 0 then
					expect(control.sentIds(2)).to.equal(table.concat(expectedIds, ","))
					control.settle[2](writeResult())
				end
				assert(queued:await())
				expect(table.concat(control.statuses, ",")).to.equal(
					if not stale then "Saved,Saved" elseif survivor then "Saved,Superseded,Saved" else "Saved,Superseded"
				)
				if stale then
					local superseded = control.results[2].superseded
					expect(#superseded.updated).to.equal(1)
					expect(superseded.updated[1].id).to.equal("EDITED")
				end
			end)
			control.cleanup()
			assert(
				success,
				`Replaced {replaced}, removed {removed}, and survivor {survivor} failed. {tostring(problem)}`
			)
		end
	end)

	it("should still report a genuine outcome for a surviving instance beside a superseded one", function()
		for _, staleNeighbor in { false, true } do
			for _, outcome in { "Conflicted", "Failed" } do
				local session, part, control = queuedPartSession()
				local success, problem = pcall(function()
					control.edit(part, 8)
					control.edit(control.other, 3)
					local queued = session:flushChanges()
					if staleNeighbor then
						control.remove()
					end
					control.settle[1](writeResult())
					assert(control.first:await())
					expect(control.sentIds(2)).to.equal(if staleNeighbor then "OTHER" else "EDITED,OTHER")
					control.settle[2](if outcome == "Conflicted"
						then writeResult(nil, {
							removed_instances = {},
							added_instances = {},
							updated_instances = { { id = "OTHER", changed_properties = {} } },
						})
						else writeResult({ { id = "OTHER", property = "Size", message = "Rejected" } }))
					assert(queued:await())
					expect(table.concat(control.statuses, ",")).to.equal(
						if staleNeighbor then `Saved,Superseded,{outcome}` else `Saved,{outcome}`
					)
				end)
				control.cleanup()
				assert(success, `Stale neighbor {staleNeighbor} with "{outcome}" failed. {tostring(problem)}`)
			end
		end
	end)

	it("should supersede a queued deletion only when the filesystem removed it first", function()
		for _, removedFirst in { false, true } do
			local session, part, control = queuedPartSession()
			local success, problem = pcall(function()
				part.Parent = nil
				session:__queueChange(part, "Parent")
				local queued = session:flushChanges()
				expect(session.__pendingDeletions.EDITED).to.equal(part)
				if removedFirst then
					control.remove()
				end
				control.settle[1](writeResult())
				assert(control.first:await())
				expect(#control.requests).to.equal(if removedFirst then 1 else 2)
				if not removedFirst then
					expect(control.requests[2].removed[1]).to.equal("EDITED")
					control.settle[2](writeResult())
				end
				assert(queued:await())
				expect(table.concat(control.statuses, ",")).to.equal(
					if removedFirst then "Saved,Superseded" else "Saved,Saved"
				)
				expect(session.__pendingDeletions.EDITED).to.equal(nil)
			end)
			control.cleanup()
			assert(success, `Removed first {removedFirst} failed. {tostring(problem)}`)
		end
	end)

	it("should supersede a batch whose target a publication changes while omitted properties replay", function()
		for _, removal in { false, true } do
			local session, part, control = queuedPartSession()
			local success, problem = pcall(function()
				-- Replaying omitted properties runs precommit hooks, which may yield. A
				-- publication landing meanwhile changes the target after it was encoded.
				local finishOmitted = session.__finishOmittedLocalProperties
				session.__finishOmittedLocalProperties = function(...)
					if removal then
						control.remove()
					else
						control.replace()
					end
					return finishOmitted(...)
				end
				control.edit(part, 8)
				local queued = session:flushChanges()
				control.settle[1](writeResult())
				assert(control.first:await())
				expect(#control.requests).to.equal(1)
				assert(queued:await())
				expect(table.concat(control.statuses, ",")).to.equal("Saved,Superseded")
			end)
			control.cleanup()
			assert(success, `Removal {removal} failed. {tostring(problem)}`)
		end
	end)

	it("should keep a newer instance's deletion guard when an older deletion under its id settles", function()
		for _, outcome in { "Superseded", "Mixed", "Saved", "Failed" } do
			local session, part, control = queuedPartSession()
			local success, problem = pcall(function()
				local root = part.Parent
				local dispatched = outcome == "Saved" or outcome == "Failed"
				part.Parent = nil
				session:__queueChange(part, "Parent")
				if outcome == "Mixed" then
					control.edit(control.other, 3)
				end
				local older = session:flushChanges()
				if dispatched then
					control.settle[1](writeResult())
					assert(control.first:await())
					expect(control.requests[2].removed[1]).to.equal("EDITED")
				end

				-- Studio undoes the Part's deletion, the filesystem replaces it, and Studio
				-- then deletes the replacement Folder under the same id.
				part.Parent = root
				control.replace()
				local folder = control.folder
				expect(folder.Parent).to.equal(root)
				folder.Parent = nil
				session:__queueChange(folder, "Parent")
				local newer = session:flushChanges()
				expect(session.__pendingDeletions.EDITED).to.equal(folder)

				if outcome == "Failed" then
					control.fail[2]("The connection dropped")
				elseif dispatched then
					control.settle[2](writeResult())
				else
					control.settle[1](writeResult())
					assert(control.first:await())
					if outcome == "Mixed" then
						expect(control.sentIds(2)).to.equal("OTHER")
						control.settle[2](writeResult())
					end
				end
				older:await()
				expect(session.__pendingDeletions.EDITED).to.equal(folder)

				-- An undo before the Folder's deletion announcement keeps it restored.
				local index = #control.requests
				expect(control.requests[index].removed[1]).to.equal("EDITED")
				folder.Parent = root
				session:__applyPatch({ added = {}, removed = { "EDITED" }, updated = {} }, 3)
				expect(folder.Parent).to.equal(root)
				control.settle[index](writeResult())
				assert(newer:await())
			end)
			control.cleanup()
			assert(success, `Outcome "{outcome}" failed. {tostring(problem)}`)
		end
	end)

	it("should neither send a stopped session's batch nor supersede a new session's write", function()
		local old, part, oldControl = queuedPartSession()
		local new, unused, newControl = propertySession("Part")
		local success, problem = pcall(function()
			oldControl.edit(part, 8)
			local stale = old:flushChanges()
			old:stop()
			oldControl.settle[1](writeResult())
			stale:await()
			expect(#oldControl.requests).to.equal(1)

			-- The reconnected session tracks the same instance under the same id.
			local statuses = {}
			new:setSyncResultCallback(function(status)
				table.insert(statuses, status)
			end)
			new.__instanceMap:insert("EDITED", part)
			part.Size = Vector3.new(9, 4, 2)
			new:__queueChange(part, "Size")
			local write = new:flushChanges()
			expect(#newControl.requests).to.equal(1)
			expect(newControl.requests[1].updated[1].id).to.equal("EDITED")
			newControl.settle[1](writeResult())
			assert(write:await())
			expect(table.concat(statuses, ",")).to.equal("Saved")
			expect(#oldControl.requests).to.equal(1)
		end)
		oldControl.cleanup()
		new:stop()
		unused:Destroy()
		assert(success, problem)
	end)

	it("should keep a secured recovery checkpoint while superseding the script's queued Source write", function()
		local session, module, control = sourceRecoverySession()
		local instanceMap = session.__instanceMap
		local root = Instance.new("Folder")
		instanceMap.onChildAdded = nil
		module.Parent = root
		instanceMap:insert("ROOT", root)
		instanceMap.knownParents[module] = root
		instanceMap.observedParents[module] = root
		session.__reconciler.applyPatch = function(_, patch)
			for _, id in patch.removed do
				instanceMap:destroyId(id)
			end
			return { added = {}, removed = {}, updated = {} }
		end
		local statuses = {}
		session:setSyncResultCallback(function(status)
			table.insert(statuses, status)
		end)
		local begun = 0
		local begin = session.__sourceHistory.begin
		session.__sourceHistory.begin = function(history, ...)
			begun += 1
			return begin(history, ...)
		end
		local success, problem = pcall(function()
			local first = session:__writePatch({ added = {}, removed = {}, updated = {} })
			session:__queueChange(module, "Source")
			local queued = session:flushChanges()
			expect(#control.requests).to.equal(1)

			local applying = session:__applyPatch({ added = {}, removed = { "EDITED" }, updated = {} }, 1)
			expect(#control.checkpoints).to.equal(1)
			expect(control.checkpoints[1].source).to.equal("return 'draft'")
			control.finishCheckpoint({ checkpointId = "secured" })
			assert(applying:await())
			expect(instanceMap.fromIds.EDITED).to.equal(nil)

			control.settle[1](writeResult())
			assert(first:await())
			-- The removed script's draft lives in its checkpoint. Its write is neither sent,
			-- begun as Source history, nor reported as saved.
			expect(#control.requests).to.equal(1)
			assert(queued:await())
			expect(begun).to.equal(0)
			expect(table.concat(statuses, ",")).to.equal("Conflicted,Saved,Superseded")
			expect(#control.checkpoints).to.equal(1)
		end)
		session:stop()
		module:Destroy()
		root:Destroy()
		assert(success, problem)
	end)

	it("should partition superseded operations without changing intact patches", function()
		local kept = Instance.new("Folder")
		local replaced = Instance.new("Folder")
		local replacement = Instance.new("Folder")
		local patch = {
			added = { NEW = { parent = "KEPT" } },
			removed = { "REMOVED", "KEPT" },
			updated = {
				{ id = "KEPT", changedProperties = {} },
				{ id = "REPLACED", changedProperties = {} },
				{ id = "UNTRACKED", changedProperties = {} },
			},
		}
		local before = { KEPT = kept, REMOVED = replaced, REPLACED = replaced }
		local targets = ServeSession.captureOperationTargets(patch, before)
		local intact, none = ServeSession.partitionSupersededOperations(patch, targets, before)
		expect(intact).to.equal(patch)
		expect(#none.updated + #none.removed).to.equal(0)

		local after = { KEPT = kept, REPLACED = replacement, UNTRACKED = kept }
		for _ = 1, 2 do
			local sent, superseded = ServeSession.partitionSupersededOperations(patch, targets, after)
			expect(sent.added).to.equal(patch.added)
			expect(table.concat(sent.removed, ",")).to.equal("KEPT")
			expect(#sent.updated).to.equal(2)
			expect(sent.updated[1].id).to.equal("KEPT")
			expect(sent.updated[2].id).to.equal("UNTRACKED")
			expect(table.concat(superseded.removed, ",")).to.equal("REMOVED")
			expect(#superseded.updated).to.equal(1)
			expect(superseded.updated[1].id).to.equal("REPLACED")
			expect(#patch.updated).to.equal(3)
		end
		kept:Destroy()
		replaced:Destroy()
		replacement:Destroy()
	end)

	it("should capture a preparing batch ticket before serialization yields and drain omitted tickets", function()
		for _, omitted in { false, true } do
			local session, instance, control = sourceRecoverySession()
			local calls = {}
			session.__apiContext.write = function(_, _, cursor, _, _, predecessor)
				table.insert(calls, { Cursor = cursor, Predecessor = predecessor })
				local result = writeResult()
				result.acknowledgement = if #calls == 1 then "first-proof" else "second-proof"
				return Promise.resolve(result)
			end
			local success, problem = pcall(function()
				session:__queueChange(instance, "Name")
				local batcher = session.__changeBatcher
				local context = batcher.__onBatchTaken({ [instance] = { Name = true } })
				batcher.__pendingPropertyChanges = {}
				-- The next document edit occurs while the first batch is being encoded.
				control.text = "next draft"
				session:__queueChange(instance, "Source")
				local captured = session:__takeLocalPropertyEdits({ [instance] = { Source = true } })
				local writing = session:__writePatch(sourcePublication(control.text), 0, captured)
				expect(#calls).to.equal(0)
				local first = { added = {}, removed = {}, updated = {} }
				if not omitted then
					first.updated = { { id = "EDITED", changedName = "Renamed", changedProperties = {} } }
				end
				batcher.__onBatchPrepared(first, context)
				if not omitted then
					assert(batcher.__onChangesFlushed(first, context):await())
				end
				assert(writing:await())
				expect(#calls).to.equal(if omitted then 1 else 2)
				expect(calls[#calls].Predecessor).to.equal(if omitted then nil else "first-proof")
				expect(context.ticket.Parent).to.equal(nil)
				expect(context.ticket.Resolve).to.equal(nil)
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
		end
	end)

	it("should never substitute a later acknowledgement for captured direct write dependencies", function()
		local session, instance, control = sourceRecoverySession()
		local calls, settles = {}, {}
		session.__apiContext.write = function(_, _, cursor, _, _, predecessor, baselines)
			table.insert(calls, { Cursor = cursor, Predecessor = predecessor, Baselines = baselines })
			return Promise.new(function(resolve)
				table.insert(settles, resolve)
			end)
		end
		local success, problem = pcall(function()
			local first = session:__writePatch(sourcePublication("first"), 0)
			local second = session:__writePatch(sourcePublication("second"), 0)
			-- This captures the second ticket, not the latest capability at dispatch.
			control.text = "captured"
			session:__rememberLocalProperty(instance, "Source")
			local captured = session:__takeLocalPropertyEdits({ [instance] = { Source = true } })
			local unrelated = session:__writePatch(sourcePublication("unrelated"), 0)
			local last = session:__writePatch(sourcePublication(control.text), 0, captured)
			for index, proof in { "one", "two", "unrelated", "last" } do
				local result = writeResult()
				result.acknowledgement = proof
				settles[index](result)
			end
			assert(
				first:await() and second:await() and unrelated:await() and last:await(),
				"Captured writes must finish."
			)
			expect(calls[2].Predecessor).to.equal("one")
			expect(calls[3].Predecessor).to.equal("two")
			expect(calls[4].Predecessor).to.equal("two")
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should await a candidate baseline for typing before the remote terminal outcome", function()
		for _, kind in { "committed", "failed", "locally-cancelled", "retried", "session-stopped" } do
			local committed = kind == "committed"
			local session, instance, control = sourceRecoverySession()
			local _, generation = session.__instanceMap:getSourceRevision(instance)
			local operation = { Status = "pending", Expected = control.text, Value = "remote" }
			local calls = {}
			session.__apiContext.write = function(_, _, _, _, _, _, baselines)
				table.insert(calls, baselines.EDITED)
				return Promise.resolve(writeResult())
			end
			local success, problem = pcall(function()
				session.__sourceBaselines[instance] = { Cursor = 3, Revision = 0 }
				local operations = { Cursors = { EDITED = 7 } }
				session.__sourceApplyBatches[coroutine.running()] = operations
				session:__onSourceScheduled(instance, operation)
				session.__sourceApplyBatches[coroutine.running()] = nil
				control.text = "remote"
				session:__onInstanceChanged(instance, "Source", {
					Operation = operation,
					Generation = generation,
					Revision = 1,
					Value = control.text,
				})
				control.text = "new local typing"
				session:__onInstanceChanged(instance, "Source", {
					Generation = generation,
					Revision = 2,
					Value = control.text,
				})
				local captured = session:__takeLocalPropertyEdits({ [instance] = { Source = true } })
				local writing = session:__writePatch(sourcePublication(control.text), 0, captured)
				expect(#calls).to.equal(0)
				if kind == "session-stopped" then
					session:stop()
				end
				operation.Status = if kind == "retried"
					then "committed"
					elseif kind == "session-stopped" then "locally-cancelled"
					else kind
				operation.CommittedRevision = if committed then 1 elseif kind == "retried" then 3 else nil
				session:__onSourceOutcome(instance, operation)
				assert(writing:await())
				if kind == "session-stopped" then
					expect(#calls).to.equal(0)
				else
					expect(calls[1]).to.equal(if committed then 7 else 3)
				end
				expect(control.text).to.equal("new local typing")
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
		end
	end)

	it("should bound completed lineage without retaining ticket parents or resolvers", function()
		local session, instance = sourceRecoverySession()
		local success, problem = pcall(function()
			for index = 1, 600 do
				local ticket = session:__newWriteTicket({ session.__writeHead or false })
				session:__resolveWriteTicket(ticket, `proof-{index}`)
				session:__completeWriteTicket(ticket)
				local resolved, lineage = ticket.Promise:await()
				assert(resolved, "The ticket must resolve.")
				expect(#lineage).to.equal(math.min(index, 256))
				expect(ticket.Parent).to.equal(nil)
				expect(ticket.Resolve).to.equal(nil)
				expect(ticket.PreviousWrite).to.equal(nil)
				expect(ticket.Complete).to.equal(nil)
				expect(next(session.__writeTickets)).to.equal(nil)
			end
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should retain only complete common lineage across mixed batch intents and partial failures", function()
		for _, failed in { false, true } do
			local session, instance = sourceRecoverySession()
			local calls = {}
			session.__apiContext.write = function(_, _, _, _, _, predecessor)
				table.insert(calls, predecessor or false)
				local result = writeResult()
				result.acknowledgement = `proof-{#calls}`
				if failed and #calls == 2 then
					result.errors = { { id = "EDITED", property = "Source", message = "Rejected." } }
					result.acknowledgement = nil
				end
				return Promise.resolve(result)
			end
			local success, problem = pcall(function()
				assert(session:__writePatch(sourcePublication("first"), 0):await())
				-- Capture one intent before another successful (or partial) write.
				session:__rememberLocalProperty(instance, "Source")
				local source = session:__takeLocalPropertyEdits({ [instance] = { Source = true } })
				assert(session:__writePatch(sourcePublication("second"), 0):await())
				session:__rememberLocalProperty(instance, "Archivable")
				local other = session:__takeLocalPropertyEdits({ [instance] = { Archivable = true } })
				source.EDITED.Archivable = other.EDITED.Archivable
				assert(session:__writePatch(sourcePublication("mixed"), 0, source):await())
				expect(calls[3]).to.equal("proof-1")
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
		end
	end)

	it("should reconcile unchanged acknowledgements without opening a history recording", function()
		local session, instance, control = sourceRecoverySession()
		local history = game:GetService("ChangeHistoryService")
		local recordings = 0
		local connection = history.OnRecordingStarted:Connect(function(name)
			if string.sub(name, 1, #ServeSession.PATCH_RECORDING_PREFIX) == ServeSession.PATCH_RECORDING_PREFIX then
				recordings += 1
			end
		end)
		local success, problem = pcall(function()
			session.__sourceBaselines[instance] = { Cursor = 2, Revision = 0 }
			session:__applyPatchNow({ added = {}, removed = {}, updated = {} }, 3)
			session:__applyPatchNow(sourcePublication(control.text), 4)
			local nan = 0 / 0
			instance:SetAttribute("Special", Vector3.new(nan, 1, 2))
			local collectionService = game:GetService("CollectionService")
			collectionService:AddTag(instance, "A")
			collectionService:AddTag(instance, "B")
			local tags = collectionService:GetTags(instance)
			local sourceOnlyApply = session.__reconciler.applyPatch
			-- Exercise the real setters for these non-Source acknowledgements.
			session.__reconciler.applyPatch = nil
			session:__applyPatchNow({
				added = {},
				removed = {},
				updated = {
					{
						id = "EDITED",
						changedProperties = {
							Attributes = { Attributes = { Special = { Vector3 = { nan, 1, 2 } } } },
							Tags = { Tags = { tags[2], tags[1], tags[2] } },
							UnknownProperty = { String = "ignored" },
						},
					},
				},
			}, 7)
			session.__reconciler.applyPatch = sourceOnlyApply
			session:__applyPatchNow({
				added = {},
				removed = {},
				updated = {
					{ id = "EDITED", changedProperties = {}, changedMetadata = { ignoreUnknownInstances = true } },
				},
			}, 8)
			task.wait()
			expect(recordings).to.equal(0)
			expect(control.text).to.equal("return 'draft'")
			expect(session.__sourceBaselines[instance].Cursor).to.equal(8)
		end)
		connection:Disconnect()
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should advance metadata-only context only for unchanged consumed documents", function()
		for _, edited in { false, true } do
			local session, instance, control = sourceRecoverySession()
			local success, problem = pcall(function()
				session.__sourceBaselines[instance] = { Cursor = 2, Revision = 0 }
				local captured
				if edited then
					local original = control.text
					control.text = "edit"
					session:__rememberLocalProperty(instance, "Source")
					control.text = original
					session:__rememberLocalProperty(instance, "Source")
					captured = session:__takeLocalPropertyEdits({ [instance] = { Source = true } })
				end
				local patch = {
					added = {},
					removed = {},
					updated = {
						{ id = "EDITED", changedProperties = {}, changedMetadata = { ignoreUnknownInstances = true } },
					},
				}
				session:__applyPatchNow(patch, 8)
				expect(session.__sourceBaselines[instance].Cursor).to.equal(if edited then 2 else 8)
				if captured then
					expect(captured.EDITED.Source.sourceBaseline.Cursor).to.equal(2)
				end
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
		end
	end)

	it("should not consume a metadata context attached to suppressed Source or a pending proposal", function()
		for _, kind in { "echo", "pending", "failed" } do
			local session, instance, control = sourceRecoverySession()
			local success, problem = pcall(function()
				session.__sourceBaselines[instance] = { Cursor = 2, Revision = 0 }
				local patch = {
					added = {},
					removed = {},
					updated = {
						{ id = "EDITED", changedProperties = {}, changedMetadata = { ignoreUnknownInstances = true } },
					},
				}
				local operation
				if kind == "echo" then
					session.__sourceHistory:begin(
						"old",
						{ EDITED = { Instance = instance, Revision = 0, Source = "old" } }
					)
					session.__sourceRevisions.EDITED = { Instance = instance, Revision = 1 }
					session.__sourceBaselines[instance].Revision = 1
					patch.updated[1].changedProperties.Source = { String = "old" }
					patch.sourceOperations = { EDITED = "old" }
				elseif kind == "pending" then
					operation = { Status = "pending", Value = "not yet consumed" }
					session:__onSourceScheduled(instance, operation)
				else
					session.__reconciler.applyPatch = function()
						return patch
					end
					session.__replaceInstances = function()
						return false
					end
				end
				session:__applyPatchNow(patch, 8)
				expect(session.__sourceBaselines[instance].Cursor).to.equal(2)
				expect(control.text).to.equal("return 'draft'")
				if operation then
					operation.Status = "superseded"
					session:__onSourceOutcome(instance, operation)
				end
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
		end
	end)

	it("should not turn a partially applied packet or an echo into consumed Source", function()
		local session, instance, control = sourceRecoverySession()
		local other = Instance.new("ModuleScript")
		session.__instanceMap:insert("OTHER", other)
		local success, problem = pcall(function()
			session.__sourceBaselines[instance] = { Cursor = 1, Revision = 0 }
			session.__sourceBaselines[other] = { Cursor = 1, Revision = 0 }
			local operations = { Cursors = { EDITED = 4, OTHER = 5 } }
			session.__sourceApplyBatches[coroutine.running()] = operations
			local first = { Status = "pending", Value = control.text, NoChange = true }
			local second = { Status = "pending", Value = "unapplied" }
			session:__onSourceScheduled(instance, first)
			session:__onSourceScheduled(other, second)
			session.__sourceApplyBatches[coroutine.running()] = nil
			first.Status = "committed"
			session:__onSourceOutcome(instance, first)
			control.cursor = 0
			expect(session.__sourceBaselines[instance].Cursor).to.equal(4)
			expect(session.__sourceBaselines[other].Cursor).to.equal(1)
			second.Status = "failed"
			session:__onSourceOutcome(other, second)
			expect(session.__sourceBaselines[other].Cursor).to.equal(1)
			session:__rememberLocalProperty(instance, "Source")
			session.__sourceHistory:begin(
				"older",
				{ EDITED = { Instance = instance, Revision = 0, Source = control.text } }
			)
			session:__applyPatch(sourcePublication("older bytes", "older"), 8)
			expect(session.__sourcePublicationCursors[instance]).to.equal(8)
			expect(session.__sourceBaselines[instance].Cursor).to.equal(4)
		end)
		session:stop()
		instance:Destroy()
		other:Destroy()
		assert(success, problem)
	end)

	it("should resolve preparing tickets on session cancellation without sending dependent drafts", function()
		local session, instance, control = sourceRecoverySession()
		local success, problem = pcall(function()
			session:__queueChange(instance, "Name")
			local context = session.__changeBatcher.__onBatchTaken({ [instance] = { Name = true } })
			session:__rememberLocalProperty(instance, "Source")
			local captured = session:__takeLocalPropertyEdits({ [instance] = { Source = true } })
			local writing = session:__writePatch(sourcePublication(control.text), 0, captured)
			expect(#control.requests).to.equal(0)
			session:stop()
			assert(writing:await())
			expect(#control.requests).to.equal(0)
			expect(context.ticket.Resolve).to.equal(nil)
			expect(session:getSyncResults()[1].status).to.equal("Failed")
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it(
		"should establish initial READ baselines only on matching documents without rewriting captured intent",
		function()
			for _, matches in { false, true } do
				local session, instance, control = sourceRecoverySession()
				session.__apiContext.read = function()
					return Promise.resolve({
						messageCursor = 7,
						instances = {
							EDITED = {
								Properties = {
									Source = { String = if matches then control.text else "unapplied server text" },
								},
							},
						},
					})
				end
				session.__apiContext.setMessageCursor = function(_, cursor)
					control.cursor = cursor
				end
				session.__reconciler.hydrate = function() end
				session.__reconciler.diff = function()
					return true, { added = {}, removed = {}, updated = {} }
				end
				local success, problem = pcall(function()
					session:__rememberLocalProperty(instance, "Source")
					local captured = session:__takeLocalPropertyEdits({ [instance] = { Source = true } })
					assert(session:__initialSync({ rootInstanceId = "ROOT" }):await())
					local baseline = session.__sourceBaselines[instance]
					expect(baseline and baseline.Cursor).to.equal(if matches then 7 else nil)
					expect(captured.EDITED.Source.sourceBaseline).to.equal(nil)
					session.__apiContext.write = function(_, _, _, _, _, _, baselines)
						expect(next(baselines)).to.equal(nil)
						return Promise.resolve(writeResult())
					end
					assert(session:__writePatch(sourcePublication(control.text), 0, captured):await())
				end)
				session:stop()
				instance:Destroy()
				assert(success, problem)
			end
		end
	)

	it("should baseline only successfully reified new matching documents", function()
		for _, kind in { "new", "existing", "unapplied", "pending", "committed" } do
			local session, instance, control = sourceRecoverySession()
			local target = Instance.new("ModuleScript")
			local operation
			local patch = {
				added = {
					EDITED = {
						Id = "EDITED",
						Name = "Module",
						ClassName = "ModuleScript",
						Children = {},
						Properties = { Source = { String = control.text } },
					},
				},
				removed = {},
				updated = {},
			}
			session.__reconciler.applyPatch = function()
				if kind ~= "existing" then
					session.__instanceMap:insert("EDITED", target)
				end
				if kind == "pending" or kind == "committed" then
					operation = { Status = "pending", Value = control.text, Expected = "before reification" }
					session:__onSourceScheduled(target, operation)
				end
				return if kind == "unapplied" then patch else { added = {}, removed = {}, updated = {} }
			end
			session.__replaceInstances = function()
				return false
			end
			local success, problem = pcall(function()
				local applying = session:__applyPatchNow(patch, 9)
				local baseline = session.__sourceBaselines[target]
				expect(baseline and baseline.Cursor).to.equal(if kind == "new" then 9 else nil)
				expect(session.__sourceBaselines[instance]).to.equal(nil)
				if operation then
					operation.Status = if kind == "committed" then "committed" else "locally-cancelled"
					session:__onSourceOutcome(target, operation)
					expect(applying:await()).to.equal(kind == "committed")
					local consumed = session.__sourceBaselines[target]
					expect(consumed and consumed.Cursor).to.equal(if kind == "committed" then 9 else nil)
				end
			end)
			session:stop()
			instance:Destroy()
			target:Destroy()
			assert(success, problem)
		end
	end)

	it("should revalidate document intent after a precommit hook edits the buffer", function()
		local session, instance, control = sourceRecoverySession()
		session.__applyPatchNow = ServeSession.__applyPatchNow
		session.__reconciler.applyPatch = function(_, patch)
			for _, update in patch.updated do
				if update.changedProperties.Source then
					control.text = update.changedProperties.Source.String
				end
			end
			return { added = {}, removed = {}, updated = {} }
		end
		session:hookPrecommit(function()
			control.text = "new typing during hook"
			session:__queueChange(instance, "Source")
		end)
		local success, problem = pcall(function()
			session:__applyPatchNow(sourcePublication("filesystem"), 1)
			expect(control.text).to.equal("new typing during hook")
			expect(session.__localPropertyEdits.EDITED.Source.serverValue.String).to.equal("filesystem")
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should not batch a filesystem Source commit whose notification arrives after return", function()
		local createSourceSetter = require(script.Parent.Reconciler.setSource)
		local applyPatch = require(script.Parent.Reconciler.applyPatch)
		for _, delayed in { false, true } do
			local session, instance, control = sourceRecoverySession()
			local map = session.__instanceMap
			map:removeId("EDITED")
			instance.Source = control.text
			local changed
			local ready = {}
			map.sourceSetter = createSourceSetter({
				ConnectChanged = function(_, callback)
					changed = callback
					return {
						Disconnect = function()
							changed = nil
						end,
					}
				end,
				GetEditorSource = function()
					return control.text
				end,
				Spawn = function(callback)
					table.insert(ready, callback)
				end,
				UpdateSourceAsync = function(_, propose)
					local value = propose()
					if value ~= nil then
						control.text, instance.Source = value, value
						if not delayed then
							changed()
						end
					end
				end,
			})
			map.__isGameRunning = function()
				return false
			end
			map.onInstanceChanged = function(target, property, observation)
				session:__onInstanceChanged(target, property, observation)
			end
			map:insert("EDITED", instance)
			session.__reconciler.applyPatch = function(_, patch)
				return applyPatch(map, patch)
			end
			local success, problem = pcall(function()
				local applying = session:__applyPatchNow(sourcePublication("return 'filesystem'"), 1)
				expect(#ready).to.equal(1)
				table.remove(ready, 1)()
				assert(applying:await())
				if delayed then
					changed()
				end
				control.cursor = 1
				session:flushChanges()
				expect(control.text).to.equal("return 'filesystem'")
				expect(session.__changeBatcher:isEmpty()).to.equal(true)
				expect(session.__localPropertyEdits.EDITED).to.equal(nil)
				expect(session.__sourceDrafts.EDITED).to.equal(nil)
				expect(#control.requests).to.equal(0)
				expect(#session:getSyncResults()).to.equal(0)
				expect(session.__sourceBaselines[instance].Cursor).to.equal(1)

				control.text, instance.Source = "return 'typed'", "return 'typed'"
				changed()
				local writing = session:flushChanges()
				expect(#control.requests).to.equal(1)
				expect(control.requests[1].updated[1].changedProperties.Source.String).to.equal("return 'typed'")
				control.settle[1](writeResult())
				assert(writing:await())
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
		end
	end)

	it("should defer a candidate remote notification until its actual commit is confirmed", function()
		local session, instance, control = sourceRecoverySession()
		local _, generation = session.__instanceMap:getSourceRevision(instance)
		local operation =
			{ Status = "pending", Expected = control.text, Value = "return 'filesystem'", Generation = generation }
		local operations = {}
		session.__sourceApplyBatches[coroutine.running()] = operations
		session:__onSourceScheduled(instance, operation)
		session.__sourceApplyBatches[coroutine.running()] = nil
		local success, problem = pcall(function()
			control.text = operation.Value
			session:__onInstanceChanged(
				instance,
				"Source",
				{ Operation = operation, Generation = generation, Revision = 1, Value = operation.Value }
			)
			expect(session.__changeBatcher:isEmpty()).to.equal(true)
			expect(session.__sourceDrafts.EDITED ~= nil).to.equal(true)
			operation.Status = "committed"
			operation.CommittedRevision = 1
			session:__onSourceOutcome(instance, operation)
			expect(session:__awaitSourceOperations(operations):await()).to.equal(true)
			expect(session.__sourceDrafts.EDITED).to.equal(nil)
			expect(session.__localPropertyEdits.EDITED).to.equal(nil)
			expect(session.__changeBatcher:isEmpty()).to.equal(true)
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should promote a rejected candidate observation to genuine local intent", function()
		local session, instance, control = sourceRecoverySession()
		local _, generation = session.__instanceMap:getSourceRevision(instance)
		local operation = { Status = "pending", Expected = "older", Value = control.text, Generation = generation }
		local success, problem = pcall(function()
			session:__onSourceScheduled(instance, operation)
			session:__onInstanceChanged(
				instance,
				"Source",
				{ Operation = operation, Generation = generation, Revision = 1, Value = control.text }
			)
			expect(session.__changeBatcher:isEmpty()).to.equal(true)
			operation.Status = "locally-cancelled"
			operation.Reason = "local-edit"
			session:__onSourceOutcome(instance, operation)
			expect(session.__changeBatcher:isEmpty()).to.equal(false)
			expect(session.__sourceDrafts.EDITED.Source).to.equal(control.text)
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should retire a secured draft after authoritative Source commits without a notification", function()
		local session, instance, control = sourceRecoverySession()
		local success, problem = pcall(function()
			session:__rememberLocalProperty(instance, "Source")
			session.__sourceDrafts.EDITED.CheckpointSource = control.text
			session.__localPropertyEdits = {}
			local operation = { Status = "pending", Expected = control.text, Value = "return 'disk'" }
			session:__onSourceScheduled(instance, operation)
			control.text = operation.Value
			operation.Status = "committed"
			session:__onSourceOutcome(instance, operation)
			expect(session.__sourceDrafts.EDITED).to.equal(nil)
			expect(session:__checkpointDisplacedSources(sourcePublication("return 'next disk revision'"), 2)).to.equal(
				nil
			)
			expect(#control.checkpoints).to.equal(0)
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should acknowledge no-op Source writes without clearing deferred or conflicted drafts", function()
		for _, deferred in { false, true } do
			for _, conflict in { false, true } do
				local result = writeResult(
					if deferred
						then { { id = "SCRIPT", property = "Source", kind = "sourceSerializationDeferred" } }
						else nil
				)
				if conflict then
					result.conflicts.updated_instances =
						{ { id = "ANCESTOR", changedParent = "OTHER", changed_properties = {} } }
				end
				expect(ServeSession.sourceWriteSucceeded(result, "SCRIPT", { "ANCESTOR" })).to.equal(
					not deferred and not conflict
				)
			end
		end
	end)

	it("should suppress a proven old Source echo even after newer intent was acknowledged", function()
		local session, instance, control = sourceRecoverySession()
		local success, problem = pcall(function()
			session:__rememberLocalProperty(instance, "Source")
			session.__sourceHistory:begin(
				"old",
				{ EDITED = { Instance = instance, Revision = 1, Source = control.text } }
			)
			session.__sourceHistory:finish("old")
			control.text = "return 'newer saved text'"
			session:__rememberLocalProperty(instance, "Source")
			session.__localPropertyEdits = {}
			session.__sourceDrafts = {}
			session:__applyPatch(sourcePublication("return 'draft'", "old"), 1)
			expect(control.text).to.equal("return 'newer saved text'")
			expect(#control.checkpoints).to.equal(0)
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should keep ambiguous transport outcomes pinned until their session ends", function()
		local session, instance, control = sourceRecoverySession()
		local clock = 0
		local operation
		session.__sourceHistory = SourceHistory.new({
			Clock = function()
				return clock
			end,
			Horizon = 10,
			MaxBytes = 8192,
			MaxEntries = 32,
		})
		session.__apiContext.write = function(_self, _patch, _cursor, _authority, identity)
			operation = identity
			return Promise.reject("The acknowledgement was lost.")
		end
		local success, problem = pcall(function()
			session:__rememberLocalProperty(instance, "Source")
			session:__writePatch(sourcePublication(control.text), 0):await()
			clock = 100
			control.text = "return 'newer draft'"
			session:__rememberLocalProperty(instance, "Source")
			expect(session.__sourceHistory:classify("EDITED", operation, instance, 2)).to.equal("Echo")
			session:__applyPatch(sourcePublication("return 'draft'", operation), 1)
			expect(control.text).to.equal("return 'newer draft'")
			expect(#control.checkpoints).to.equal(0)
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should retain pending Source intent across a structural refresh that preserves its identity", function()
		local session, instance, control = sourceRecoverySession()
		local parent = Instance.new("Folder")
		instance.Parent = parent
		session.__instanceMap:insert("PARENT", parent)
		local success, problem = pcall(function()
			session:__rememberLocalProperty(instance, "Source")
			local entry = session.__localPropertyEdits.EDITED.Source
			local patch = sourcePublication("return 'refreshed filesystem'")
			table.insert(patch.updated, { id = "PARENT", changedName = "MovedParent", changedProperties = {} })
			local filtered = session:__protectLocalProperties(patch, 1)
			expect(session.__localPropertyEdits.EDITED.Source).to.equal(entry)
			expect(#filtered.updated).to.equal(1)
			expect(filtered.updated[1].changedName).to.equal("MovedParent")
			expect(session:__checkpointDisplacedSources(filtered, 1)).to.equal(nil)
			expect(control.text).to.equal("return 'draft'")
		end)
		session:stop()
		parent:Destroy()
		assert(success, problem)
	end)

	it("should discover initial open drafts before structural replacement or subtree removal", function()
		for _, replacingClass in { false, true } do
			local session, instance, control = sourceRecoverySession()
			local parent = Instance.new("Folder")
			instance.Parent = parent
			session.__initialSourceRecovery = true
			session.__hasOpenScriptDocument = function(_self, target)
				return target == instance
			end
			local success, problem = pcall(function()
				local patch = if replacingClass
					then {
						added = {},
						removed = {},
						updated = { { id = "EDITED", changedClassName = "Folder", changedProperties = {} } },
					}
					else { added = {}, removed = { parent }, updated = {} }
				local securing = session:__checkpointDisplacedSources(patch, 1)
				expect(#control.checkpoints).to.equal(1)
				expect(control.checkpoints[1].source).to.equal("return 'draft'")
				control.finishCheckpoint({ checkpointId = "initial-draft" })
				expect(securing:await()).to.equal(true)
			end)
			session:stop()
			parent:Destroy()
			assert(success, problem)
		end
	end)

	it("should refuse initial removal when an open draft has no checkpointable identity", function()
		local session, instance, control = sourceRecoverySession()
		local unknown = Instance.new("ModuleScript")
		session.__initialSourceRecovery = true
		session.__hasOpenScriptDocument = function(_self, target)
			return target == unknown
		end
		local success, problem = pcall(function()
			local securing =
				session:__checkpointDisplacedSources({ added = {}, removed = { unknown }, updated = {} }, 1)
			expect(securing:await()).to.equal(false)
			expect(#control.checkpoints).to.equal(0)
			expect(control.text).to.equal("return 'draft'")
		end)
		session:stop()
		instance:Destroy()
		unknown:Destroy()
		assert(success, problem)
	end)

	it("should secure the exact editor draft before applying a genuine filesystem revision", function()
		local session, instance, control = sourceRecoverySession()
		local success, problem = pcall(function()
			session:__rememberLocalProperty(instance, "Source")
			session.__localPropertyEdits = {}
			local applying = session:__applyPatch(sourcePublication("return 'filesystem'"), 1)
			expect(control.text).to.equal("return 'draft'")
			expect(control.checkpoints[1].source).to.equal("return 'draft'")
			expect(control.checkpoints[1].expectedSource).to.equal("return 'filesystem'")
			control.finishCheckpoint({ checkpointId = "secured" })
			expect(applying:await()).to.equal(true)
			expect(control.text).to.equal("return 'filesystem'")
			expect(session:getSyncResults()[1].status).to.equal("Conflicted")
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should retain the latest draft when checkpoint storage fails or typing overtakes storage", function()
		for _, newer in { false, true } do
			local session, instance, control = sourceRecoverySession()
			local success, problem = pcall(function()
				session:__rememberLocalProperty(instance, "Source")
				session.__localPropertyEdits = {}
				local applying = session:__applyPatch(sourcePublication("return 'filesystem'"), 1)
				if newer then
					control.text = "return 'newest draft'"
					session:__rememberLocalProperty(instance, "Source")
					control.finishCheckpoint({ checkpointId = "previous draft only" })
				else
					control.failCheckpoint("The recovery cache is full.")
				end
				expect(applying:await()).to.equal(false)
				expect(control.text).to.equal(if newer then "return 'newest draft'" else "return 'draft'")
				expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
		end
	end)

	it("should preserve integrated document intent over one thousand replayable acknowledgement schedules", function()
		local Source = require(script.Parent.Reconciler.setSource)
		for seed = 1, 1000 do
			local control = { cursor = 0, text = "return 'initial'", requests = {}, jobs = {} }
			local changed
			local setter = Source({
				ConnectChanged = function(_, callback)
					changed = callback
					return { Disconnect = function() end }
				end,
				GetEditorSource = function()
					return control.text
				end,
				Spawn = function(callback)
					table.insert(control.jobs, callback)
				end,
				UpdateSourceAsync = function(_, callback)
					local value = callback(control.text)
					if value ~= nil and value ~= control.text then
						control.text = value
						changed()
					end
				end,
			})
			local session = ServeSession.new({
				twoWaySync = true,
				apiContext = {
					getMessageCursor = function()
						return control.cursor
					end,
					disconnect = function() end,
					write = function(_, _, cursor, _, operation, predecessor, baselines)
						return Promise.new(function(resolve)
							table.insert(control.requests, {
								Operation = operation,
								Resolve = resolve,
								Cursor = cursor,
								Predecessor = predecessor,
								Baselines = baselines,
							})
						end)
					end,
				},
			})
			session.__changeBatcher.__renderSteppedConnection:Disconnect()
			session.__deferredChanges = nil
			session.__instanceMap.sourceSetter = setter
			session.__instanceMap.__isGameRunning = function()
				return false
			end
			session.__readEditorSource = function()
				return control.text
			end
			local instance = Instance.new("ModuleScript")
			session.__instanceMap:insert("EDITED", instance)
			local function edit(text)
				control.text = text
				changed()
			end
			local function write()
				local captured = session:__takeLocalPropertyEdits({ [instance] = { Source = true } })
				return session:__writePatch({
					added = {},
					removed = {},
					updated = {
						{ id = "EDITED", changedProperties = { Source = { String = control.text } } },
					},
				}, control.cursor, captured)
			end
			local function acknowledge(index)
				local response = writeResult()
				response.messageCursor = index
				response.operationId = control.requests[index].Operation
				response.acknowledgement = `proof-{index}`
				control.requests[index].Resolve(response)
			end
			local function publish(text, operation, cursor)
				local applying = session:__applyPatch(sourcePublication(text, operation), cursor)
				while #control.jobs > 0 do
					assert(table.remove(control.jobs, 1))()
				end
				if applying ~= nil then
					assert(applying:await(), `Source publication failed at seed {seed}.`)
				end
			end
			local randomState = seed
			local function choose()
				randomState = randomState * 48271 % 2147483647
				return randomState
			end
			local success, problem = pcall(function()
				publish(control.text, nil, 0)
				for generation = 1, 8 do
					local firstIndex, latestIndex = generation * 2 - 1, generation * 2
					local first = `return 'first {seed}/{generation}'`
					local latest = `return 'latest {seed}/{generation}'`
					edit(first)
					local firstWrite = write()
					local operation = control.requests[firstIndex].Operation
					local earlyAcknowledgement = choose() % 2 == 0
					if earlyAcknowledgement then
						acknowledge(firstIndex)
					end
					edit(latest)
					if choose() % 2 == 0 then
						edit(first)
						edit(latest)
					end
					local secondWrite = write()
					publish(first, operation, firstIndex)
					assert(
						control.text == latest,
						`An earlier echo rewound typing at seed {seed}, generation {generation}.`
					)
					if not earlyAcknowledgement then
						acknowledge(firstIndex)
					end
					assert(firstWrite:await(), `The first write failed at seed {seed}.`)
					expect(control.requests[firstIndex].Predecessor).to.equal(
						if firstIndex == 1 then nil else `proof-{firstIndex - 1}`
					)
					expect(control.requests[latestIndex].Predecessor).to.equal(`proof-{firstIndex}`)
					expect(control.requests[firstIndex].Cursor).to.equal((generation - 1) * 2)
					expect(control.requests[firstIndex].Baselines.EDITED).to.equal((generation - 1) * 2)
					expect(control.requests[latestIndex].Baselines.EDITED).to.equal((generation - 1) * 2)
					for _ = 1, choose() % 4 do
						publish(first, operation, firstIndex)
					end
					acknowledge(latestIndex)
					assert(secondWrite:await(), `The latest write failed at seed {seed}.`)
					control.cursor = latestIndex
					session:__releaseLocalProperties(latestIndex)
					publish(latest, control.requests[latestIndex].Operation, latestIndex)
					for _ = 1, 1 + choose() % 4 do
						publish(first, operation, firstIndex)
					end
					assert(
						control.text == latest,
						`A settled earlier echo rewound typing at seed {seed}, generation {generation}.`
					)
					assert(session.__sourceDrafts.EDITED == nil, `A saved draft remained at seed {seed}.`)
					assert(next(session.__remoteSources) == nil, `A Source operation remained at seed {seed}.`)
				end
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
			if seed % 32 == 0 then
				task.wait()
			end
		end
	end)

	it("should not replay buffered Source behind a newer queued filesystem publication", function()
		local session, instance, control = sourceRecoverySession()
		local release
		session.__pendingSourcePatch = Promise.new(function(resolve)
			release = resolve
		end)
		session.__localPropertyEdits.EDITED = {
			Source = {
				cursor = 1,
				serverCursor = 1,
				serverInstance = instance,
				serverValue = { String = "return 'disk1'" },
			},
		}
		local success, problem = pcall(function()
			local newer = session:__applyPatch(sourcePublication("return 'disk2'"), 2)
			local replay = session:__releaseLocalProperties(1)
			release()
			expect(newer:getStatus()).to.equal(Promise.Status.Resolved)
			if replay ~= nil then
				expect(replay:getStatus()).to.equal(Promise.Status.Resolved)
			end
			expect(control.text).to.equal("return 'disk2'")
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should not classify matching historical text without provenance as an echo", function()
		local session, instance, control = sourceRecoverySession()
		local success, problem = pcall(function()
			session.__sourceHistory:begin(
				"old",
				{ EDITED = { Instance = instance, Revision = 0, Source = "return 'historical'" } }
			)
			session.__sourceHistory:finish("old")
			session:__rememberLocalProperty(instance, "Source")
			session.__localPropertyEdits = {}
			local applying = session:__applyPatch(sourcePublication("return 'historical'"), 1)
			expect(#control.checkpoints).to.equal(1)
			control.finishCheckpoint({ checkpointId = "secured" })
			expect(applying:await()).to.equal(true)
			expect(control.text).to.equal("return 'historical'")
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should restore a checkpoint only as an explicit guarded local editor change", function()
		local session, instance, control = sourceRecoverySession()
		session.__apiContext.readSourceCheckpoint = function()
			return Promise.resolve({
				sessionId = "session",
				checkpoint = { id = "EDITED", source = "return 'recovered'" },
			})
		end
		session.__updateEditorSource = function(self, _instance, callback)
			local value = callback()
			if value ~= nil then
				control.text = value
				self:__rememberLocalProperty(instance, "Source")
			end
		end
		local success, problem = pcall(function()
			local restored, result = session:restoreSourceCheckpoint("checkpoint", "EDITED", control.text):await()
			expect(restored).to.equal(true)
			expect(result.editorRestored).to.equal(true)
			expect(control.text).to.equal("return 'recovered'")
			expect(session.__sourceDrafts.EDITED.Source).to.equal("return 'recovered'")
			expect(#control.requests).to.equal(0)
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should refuse recovery after an edit and exact reversion while reading its checkpoint", function()
		local session, instance, control = sourceRecoverySession()
		local resolveRead
		session.__apiContext.readSourceCheckpoint = function()
			return Promise.new(function(resolve)
				resolveRead = resolve
			end)
		end
		session.__updateEditorSource = function(_, _instance, callback)
			expect(callback()).to.equal(nil)
		end
		local success, problem = pcall(function()
			local restoring = session:restoreSourceCheckpoint("checkpoint", "EDITED", control.text)
			local previous = control.text
			control.text = "new typing"
			session:__rememberLocalProperty(instance, "Source")
			control.text = previous
			session:__rememberLocalProperty(instance, "Source")
			resolveRead({ sessionId = "session", checkpoint = { id = "EDITED", source = "return 'recovered'" } })
			expect(restoring:await()).to.equal(false)
			expect(control.text).to.equal(previous)
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should never replay a checkpoint onto a different tracked script identity", function()
		local session, instance, control = sourceRecoverySession()
		session.__apiContext.readSourceCheckpoint = function()
			return Promise.resolve({ sessionId = "session", checkpoint = { id = "OTHER", source = "wrong draft" } })
		end
		session.__updateEditorSource = function()
			error("A different identity must not reach the editor.")
		end
		local success, problem = pcall(function()
			expect(session:restoreSourceCheckpoint("checkpoint", "EDITED", control.text):await()).to.equal(false)
			expect(control.text).to.equal("return 'draft'")
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	it("should finish shutdown before notifying reentrant or throwing status callbacks", function()
		for _, reenter in { false, true } do
			local session, part = propertySession("Part")
			session.__status = ServeSession.Status.Connected
			local disconnected = false
			session.__apiContext.disconnect = function()
				disconnected = true
			end
			local notifications = 0
			local cleanedUp = false
			session:onStatusChanged(function(status)
				notifications += 1
				cleanedUp = status == ServeSession.Status.Disconnected
					and disconnected
					and session.__changeBatcher.__stopped
					and session.__instanceMap:size() == 0
					and session.__localPropertyEdits == nil
					and #session.__connections == 0
				if reenter and notifications == 1 then
					session:stop()
				else
					error("The disconnected status callback failed.")
				end
			end)
			local success, problem = pcall(function()
				expect(pcall(function()
					session:stop()
				end)).to.equal(true)
				expect(cleanedUp).to.equal(true)
				expect(notifications).to.equal(1)
				session:stop()
				expect(notifications).to.equal(1)
			end)
			session:onStatusChanged(nil)
			session:stop()
			part:Destroy()
			assert(success, problem)
		end
	end)

	it("should stop tracking and queued writes after a fatal acknowledgement without replaying old values", function()
		local ApiContext = require(script.Parent.ApiContext)
		local Http = require(script.Parent.Parent.Packages.Http)
		local originalPost = Http.post
		for _, body in { string.char(0x81), Http.msgpackEncode({ sessionId = "session", messageCursor = 100 }) } do
			local session, part = propertySession("Part")
			local context = ApiContext.new("http://localhost")
			context.__sessionId = "session"
			context:setMessageCursor(0)
			session.__apiContext = context
			session.__status = ServeSession.Status.Connected
			local requests = 0
			local settle
			Http.post = function()
				requests += 1
				if requests == 1 then
					return Promise.new(function(resolve)
						settle = resolve
					end)
				end
				return Promise.resolve({ code = 200, body = body })
			end
			local success, problem = pcall(function()
				part.Transparency = 0.4
				session:__queueChange(part, "Transparency")
				local first = session:flushChanges()
				part.Transparency = 0.7
				local latest = part.Transparency
				session:__queueChange(part, "Transparency")
				local second = session:flushChanges()
				session:__applyPatch({
					added = {},
					removed = {},
					updated = { { id = "EDITED", changedProperties = { Transparency = { Float32 = 0.2 } } } },
				})
				settle({ code = 200, body = body })
				first:await()
				second:await()
				expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
				expect(session.__changeBatcher.__stopped).to.equal(true)
				expect(session.__instanceMap:size()).to.equal(0)
				expect(session.__localPropertyEdits).to.equal(nil)
				expect(part.Transparency).to.equal(latest)
				expect(requests).to.equal(1)
				for _, result in session:getSyncResults() do
					expect(result.status).to.equal("Failed")
				end
			end)
			Http.post = originalPost
			session:stop()
			part:Destroy()
			assert(success, problem)
		end
	end)

	it("should stop after acknowledgement processing fails without treating it as a transport failure", function()
		local session, part, control = propertySession("Part")
		session.__status = ServeSession.Status.Connected
		local transportFailures = 0
		session.__untrackRejectedAdditions = function(_self, _patch, result)
			if result ~= nil then
				error("Acknowledgement processing failed.")
			end
			transportFailures += 1
		end
		local success, problem = pcall(function()
			part.Transparency = 0.7
			local latest = part.Transparency
			session:__queueChange(part, "Transparency")
			local first = session:flushChanges()
			local second = session:__writePatch({ added = {}, removed = {}, updated = {} }, 0, {})
			session:__applyPatch({
				added = {},
				removed = {},
				updated = { { id = "EDITED", changedProperties = { Transparency = { Float32 = 0.2 } } } },
			})
			local result = writeResult()
			result.messageCursor = 100
			control.settle[1](result)
			first:await()
			second:await()
			expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
			expect(session.__changeBatcher.__stopped).to.equal(true)
			expect(session.__localPropertyEdits).to.equal(nil)
			expect(part.Transparency).to.equal(latest)
			expect(#control.requests).to.equal(1)
			expect(transportFailures).to.equal(1)
			for _, record in session:getSyncResults() do
				expect(record.status).to.equal("Failed")
			end
		end)
		session:stop()
		part:Destroy()
		assert(success, problem)
	end)

	it("should retain local values until all acknowledgement processing succeeds", function()
		for _, caughtUp in { false, true } do
			for _, callbackFails in { false, true } do
				local session, part, control = propertySession("Part")
				session.__status = ServeSession.Status.Connected
				if callbackFails then
					session:setSyncResultCallback(function(status)
						if status == "Saved" then
							error("The result callback failed.")
						end
					end)
				else
					session.__untrackRejectedAdditions = function(_self, _patch, result)
						if result ~= nil then
							error("Acknowledgement processing failed.")
						end
					end
				end
				local success, problem = pcall(function()
					part.Transparency = 0.7
					local latest = part.Transparency
					session:__queueChange(part, "Transparency")
					local first = session:flushChanges()
					local second = session:__writePatch({ added = {}, removed = {}, updated = {} }, 0, {})
					session:__applyPatch({
						added = {},
						removed = {},
						updated = { { id = "EDITED", changedProperties = { Transparency = { Float32 = 0.2 } } } },
					})
					control.cursor = if caughtUp then 100 else 0
					local result = writeResult()
					result.messageCursor = 100
					control.settle[1](result)
					first:await()
					second:await()
					expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
					expect(part.Transparency).to.equal(latest)
					expect(#control.requests).to.equal(1)
					for _, record in session:getSyncResults() do
						expect(record.status).to.equal("Failed")
					end
				end)
				session:stop()
				part:Destroy()
				assert(success, problem)
			end
		end
	end)

	it("should keep structural failures out of replacement fallback", function()
		local InstanceMap = require(script.Parent.InstanceMap)
		local PatchSet = require(script.Parent.PatchSet)
		local Settings = require(script.Parent.Settings)
		local applyPatch = require(script.Parent.Reconciler.applyPatch)
		local original = Settings:get("enableSyncFallback")
		local instanceMap = InstanceMap.new()
		local instance = Instance.new("Folder")
		instanceMap:insert("INSTANCE", instance)
		local success, err = pcall(function()
			Settings:set("enableSyncFallback", true)
			local session = sessionState({
				__instanceMap = instanceMap,
				__precommitCallbacks = {},
				__postcommitCallbacks = {},
				__reconciler = {
					applyPatch = function(_self, patch)
						return applyPatch(instanceMap, patch)
					end,
				},
				__replaceInstances = function(_self, ids)
					expect(#ids).to.equal(0)
					return true, PatchSet.newEmpty()
				end,
			}, ServeSession)
			local patch = PatchSet.newEmpty()
			patch.updated = { { id = "INSTANCE", changedParent = "MISSING", changedProperties = {} } }
			session:__applyPatch(patch)
			expect(instanceMap.fromIds.INSTANCE).to.equal(instance)
		end)
		Settings:set("enableSyncFallback", original)
		instanceMap:stop()
		instance:Destroy()
		assert(success, err)
	end)

	it("should ignore external script opening in protected sessions before reading settings or identities", function()
		local Settings = require(script.Parent.Settings)
		local originalGet = Settings.get
		local accesses = 0
		local function refuseAccess()
			accesses += 1
			error("Protected external opening must not inspect expired identities.")
		end
		local expired = setmetatable({}, {
			__index = refuseAccess,
			__newindex = refuseAccess,
			__tostring = refuseAccess,
		})
		local session = sessionState({ __forwardSyncPolicy = {} }, ServeSession)
		local success, problem = pcall(function()
			Settings.get = refuseAccess
			session:__onActiveScriptChanged(expired)
			expect(accesses).to.equal(0)
		end)
		Settings.get = originalGet
		assert(success, problem)
	end)

	it("should report protected unapplied work without reading expired identities regardless of fallback", function()
		local PatchSet = require(script.Parent.PatchSet)
		local Settings = require(script.Parent.Settings)
		local originalGet = Settings.get
		for _, fallback in { false, true } do
			local accesses = 0
			local expired = setmetatable({}, {
				__index = function()
					accesses += 1
					error("Unapplied identities no longer permit reads.")
				end,
			})
			local patch = PatchSet.newEmpty()
			patch.updated = { { id = "EXPIRED", changedProperties = { Name = { String = "Unapplied" } } } }
			local recorded
			local session = sessionState({
				__forwardSyncPolicy = {},
				__syncDirection = "fs-to-studio",
				__precommitCallbacks = {},
				__instanceMap = { fromIds = { EXPIRED = expired }, fromInstances = {} },
				__syncStep = function()
					return function() end
				end,
				__checkForwardPreview = function() end,
				__checkForwardPreviewFresh = function() end,
				__clearForwardPreview = function() end,
				__validateForwardPatch = function() end,
				__keepUndoneDeletions = function() end,
				__protectLocalProperties = function(_self, accepted)
					return accepted
				end,
				__checkpointDisplacedSources = function() end,
				__reconciler = {
					applyPatch = function()
						return patch
					end,
				},
				__recordForwardApply = function(_self, status, _message, unapplied)
					recorded = { status = status, unapplied = unapplied }
				end,
			}, ServeSession)
			local success, problem = pcall(function()
				Settings.get = function(self, name)
					return if name == "enableSyncFallback" then fallback else originalGet(self, name)
				end
				local applied, failure = pcall(session.__applyPatchNow, session, patch)
				expect(applied).to.equal(false)
				expect(tostring(failure):find("not completely applied", 1, true) ~= nil).to.equal(true)
				expect(accesses).to.equal(0)
				expect(recorded.status).to.equal("Failed")
				expect(recorded.unapplied).to.equal(patch)
			end)
			Settings.get = originalGet
			assert(success, problem)
		end
	end)

	it("should fail protected fallback without fetching current state or replacing mapped instances", function()
		local PatchSet = require(script.Parent.PatchSet)
		local Settings = require(script.Parent.Settings)
		local originalGet = Settings.get
		local root = Instance.new("Folder")
		local requests = 0
		local function unexpectedRequest()
			requests += 1
			error("Protected fallback must not request current filesystem state.")
		end
		local session = ServeSession.new({
			apiContext = {
				serialize = unexpectedRequest,
				refPatch = unexpectedRequest,
				read = unexpectedRequest,
				write = unexpectedRequest,
				disconnect = function() end,
			},
			twoWaySync = false,
		})
		local notification
		session:setSyncResultCallback(function(status, result)
			notification = { status = status, result = result }
		end)
		local success, problem = pcall(function()
			Settings.get = function(self, name)
				return if name == "enableSyncFallback" then true else originalGet(self, name)
			end
			session:__negotiateDirection({
				protocolVersion = 18,
				sessionId = "protected-session",
				syncDirection = "fs-to-studio",
				supportedSyncDirections = { "fs-to-studio", "studio-to-fs", "bidirectional" },
				forwardSyncPolicy = { excludedChildren = {}, requireInitialConfirmation = true },
			})
			session.__instanceMap:insert("ROOT", root)
			local emptySuccess, emptyUnapplied = session:__replaceInstances({})
			expect(emptySuccess).to.equal(true)
			expect(PatchSet.isEmpty(emptyUnapplied)).to.equal(true)
			expect(session:__replaceInstances({ "ROOT" })).to.equal(false)
			expect(session.__instanceMap.fromIds.ROOT).to.equal(root)
			expect(#root:GetChildren()).to.equal(0)
			expect(requests).to.equal(0)
			local patch = PatchSet.newEmpty()
			patch.added = {
				MISSING = {
					Id = "MISSING",
					Parent = "ROOT",
					ClassName = "RojoUncreatableClass",
					Name = "MissingAddition",
					Properties = {},
					Children = {},
				},
				APPLIED = {
					Id = "APPLIED",
					Parent = "ROOT",
					ClassName = "Folder",
					Name = "AppliedSibling",
					Properties = {},
					Children = {},
				},
			}
			local applied, failure = session:__applyPatch(patch):await()
			expect(applied).to.equal(false)
			expect(tostring(failure):find("not completely applied", 1, true) ~= nil).to.equal(true)
			expect(tostring(failure):find("not bound to the reviewed revision", 1, true) ~= nil).to.equal(true)
			expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
			expect(root:FindFirstChild("MissingAddition")).to.equal(nil)
			expect(session.__instanceMap.fromIds.MISSING).to.equal(nil)
			-- Cancellation is not a transaction. Earlier successful work stays visible.
			expect(root:FindFirstChild("AppliedSibling") ~= nil).to.equal(true)
			local results = session:getSyncResults()
			expect(#results).to.equal(1)
			expect(results[1].status).to.equal("Failed")
			expect(results[1].result.partial).to.equal(true)
			expect(results[1].result.unappliedCounts.added).to.equal(1)
			expect(results[1].result.errors[1].kind).to.equal("forwardApplyIncomplete")
			expect(notification.status).to.equal("Failed")
			expect(notification.result).to.equal(results[1].result)
			expect(requests).to.equal(0)
			expect(session:getResumeKey()).to.equal(nil)
		end)
		Settings.get = originalGet
		session:destroy()
		root:Destroy()
		assert(success, problem)
	end)

	it("should unwrap native required parents and restore references without ID carriers", function()
		local PatchSet = require(script.Parent.PatchSet)
		local serialization = game:GetService("SerializationService")
		local root = Instance.new("Folder")
		local parent = Instance.new("Part")
		parent.Parent = root
		local before = Instance.new("Folder")
		before.Parent = parent
		local original = Instance.new("Attachment")
		original.Name = "OldAttachment"
		original.Parent = parent
		local after = Instance.new("Folder")
		after.Parent = parent
		local retained = Instance.new("Folder")
		retained.Parent = original
		local target = Instance.new("Part")
		target.Parent = root
		local pointer = Instance.new("ObjectValue")
		pointer.Value = target
		pointer.Parent = root
		local incoming = Instance.new("ObjectValue")
		incoming.Value = original
		incoming.Parent = root
		local templateParent = Instance.new("Part")
		local template = Instance.new("Attachment")
		template.Name = "AuthoredAttachment"
		template.CFrame = CFrame.new(2, 3, 4)
		template:SetAttribute("Authored", true)
		template.Parent = templateParent
		local templatePointer = Instance.new("ObjectValue")
		templatePointer.Name = "AuthoredLink"
		local entries = {
			ATTACHMENT = {
				modelContents = serialization:SerializeInstancesAsync({ templateParent }),
				parentClass = "Part",
			},
			POINTER = { modelContents = serialization:SerializeInstancesAsync({ templatePointer }) },
		}
		local session = ServeSession.new({
			apiContext = {
				serialize = function()
					return Promise.resolve({ instances = entries })
				end,
				refPatch = function()
					local patch = PatchSet.newEmpty()
					patch.updated = {
						{ id = "POINTER", changedProperties = { Value = { Ref = "TARGET" } } },
						{ id = "INCOMING", changedProperties = { Value = { Ref = "ATTACHMENT" } } },
					}
					return Promise.resolve({ patch = patch })
				end,
				disconnect = function() end,
			},
			twoWaySync = false,
		})
		local map = session.__instanceMap
		for id, instance in
			{
				ROOT = root,
				PARENT = parent,
				ATTACHMENT = original,
				POINTER = pointer,
				TARGET = target,
				INCOMING = incoming,
				RETAINED = retained,
			}
		do
			map:insert(id, instance)
		end
		local decodedRoots = {}
		local deserialize = session.__deserializeInstances
		session.__deserializeInstances = function(self, contents)
			local objects = deserialize(self, contents)
			table.insert(decodedRoots, objects[1])
			return objects
		end
		local success, problem = pcall(function()
			local applied, unapplied = session:__replaceInstances({ "ATTACHMENT", "POINTER", "ATTACHMENT" })
			expect(applied).to.equal(true)
			expect(PatchSet.isEmpty(unapplied)).to.equal(true)
			local replacement = map.fromIds.ATTACHMENT
			local link = map.fromIds.POINTER
			expect(replacement ~= original).to.equal(true)
			expect(replacement.Name).to.equal("AuthoredAttachment")
			expect(replacement.CFrame).to.equal(template.CFrame)
			expect(replacement:GetAttribute("Authored")).to.equal(true)
			expect(replacement.Parent).to.equal(parent)
			expect(retained.Parent).to.equal(replacement)
			expect(link.Name).to.equal("AuthoredLink")
			expect(link.Parent).to.equal(root)
			expect(link.Value).to.equal(target)
			expect(incoming.Value).to.equal(replacement)
			local children = parent:GetChildren()
			expect(children[1]).to.equal(before)
			expect(children[2]).to.equal(replacement)
			expect(children[3]).to.equal(after)
			expect(#decodedRoots).to.equal(2)
			expect(decodedRoots[2]).to.equal(link)
			expect(pcall(function()
				decodedRoots[1].Parent = root
			end)).to.equal(false)
		end)
		session:destroy()
		root:Destroy()
		original:Destroy()
		pointer:Destroy()
		templateParent:Destroy()
		templatePointer:Destroy()
		for _, object in decodedRoots do
			object:Destroy()
		end
		assert(success, problem)
	end)

	for _, kind in { "multiple roots", "wrong wrapper class", "missing wrapper child", "extra wrapper children" } do
		it(`should refuse malformed native replacements and destroy decoded roots for {kind}`, function()
			local PatchSet = require(script.Parent.PatchSet)
			local serialization = game:GetService("SerializationService")
			local root = Instance.new("Folder")
			local original = Instance.new("Folder")
			original.Parent = root
			local retained = Instance.new("Folder")
			retained.Parent = original
			local template =
				Instance.new(if kind == "multiple roots" or kind == "wrong wrapper class" then "Folder" else "Part")
			local templates = { template }
			if kind == "multiple roots" then
				table.insert(templates, Instance.new("Folder"))
			elseif kind == "extra wrapper children" then
				for _ = 1, 2 do
					Instance.new("Folder").Parent = template
				end
			end
			local decodedRoots = {}
			local refReads = 0
			local session = ServeSession.new({
				apiContext = {
					serialize = function()
						return Promise.resolve({
							instances = {
								ORIGINAL = {
									modelContents = serialization:SerializeInstancesAsync(templates),
									parentClass = if kind == "multiple roots" then nil else "Part",
								},
							},
						})
					end,
					refPatch = function()
						refReads += 1
						return Promise.resolve({ patch = PatchSet.newEmpty() })
					end,
					disconnect = function() end,
				},
				twoWaySync = false,
			})
			session.__instanceMap:insert("ROOT", root)
			session.__instanceMap:insert("ORIGINAL", original)
			local deserialize = session.__deserializeInstances
			session.__deserializeInstances = function(self, contents)
				local objects = deserialize(self, contents)
				for _, object in objects do
					table.insert(decodedRoots, object)
				end
				return objects
			end
			local success, problem = pcall(function()
				local applied = session:__replaceInstances({ "ORIGINAL" })
				expect(applied).to.equal(false)
				expect(refReads).to.equal(0)
				expect(session.__instanceMap.fromIds.ORIGINAL).to.equal(original)
				expect(original.Parent).to.equal(root)
				expect(retained.Parent).to.equal(original)
				expect(#decodedRoots).to.equal(#templates)
				for _, decoded in decodedRoots do
					expect(pcall(function()
						decoded.Parent = root
					end)).to.equal(false)
				end
			end)
			session:destroy()
			root:Destroy()
			for _, object in templates do
				object:Destroy()
			end
			for _, object in decodedRoots do
				object:Destroy()
			end
			assert(success, problem)
		end)
	end

	for _, boundary in { "native cancellation", "reference failure" } do
		it(`should discard decoded replacements before mutation after {boundary}`, function()
			local serialization = game:GetService("SerializationService")
			local root = Instance.new("Folder")
			local original = Instance.new("Folder")
			original.Parent = root
			local retained = Instance.new("Folder")
			retained.Parent = original
			local template = Instance.new("Folder")
			local contents = serialization:SerializeInstancesAsync({ template })
			local decodedRoots = {}
			local cancelled = false
			local refReads = 0
			local session = ServeSession.new({
				apiContext = {
					serialize = function()
						return Promise.resolve({ instances = { ORIGINAL = { modelContents = contents } } })
					end,
					refPatch = function()
						refReads += 1
						return Promise.reject("Injected reference request failure.")
					end,
					disconnect = function() end,
				},
				twoWaySync = false,
			})
			session.__instanceMap:insert("ROOT", root)
			session.__instanceMap:insert("ORIGINAL", original)
			local deserialize = session.__deserializeInstances
			session.__deserializeInstances = function(self, encoded)
				local objects = deserialize(self, encoded)
				for _, object in objects do
					table.insert(decodedRoots, object)
				end
				cancelled = boundary == "native cancellation"
				return objects
			end
			local success, problem = pcall(function()
				local returned, applied = pcall(session.__replaceInstances, session, { "ORIGINAL" }, function()
					assert(not cancelled, "Injected native cancellation.")
				end)
				expect(returned).to.equal(not cancelled)
				if returned then
					expect(applied).to.equal(false)
				end
				expect(refReads).to.equal(if cancelled then 0 else 1)
				expect(session.__instanceMap.fromIds.ORIGINAL).to.equal(original)
				expect(original.Parent).to.equal(root)
				expect(retained.Parent).to.equal(original)
				expect(#decodedRoots).to.equal(1)
				expect(pcall(function()
					decodedRoots[1].Parent = root
				end)).to.equal(false)
			end)
			session:destroy()
			root:Destroy()
			template:Destroy()
			for _, object in decodedRoots do
				object:Destroy()
			end
			assert(success, problem)
		end)
	end

	it("should discard unused decoded roots after a partial replacement is cancelled", function()
		local PatchSet = require(script.Parent.PatchSet)
		local serialization = game:GetService("SerializationService")
		local root = Instance.new("Folder")
		local first = Instance.new("Folder")
		first.Parent = root
		local second = Instance.new("Folder")
		second.Parent = root
		local retained = Instance.new("Folder")
		retained.Parent = first
		local template = Instance.new("Folder")
		local contents = serialization:SerializeInstancesAsync({ template })
		local session = ServeSession.new({
			apiContext = {
				serialize = function()
					return Promise.resolve({
						instances = { FIRST = { modelContents = contents }, SECOND = { modelContents = contents } },
					})
				end,
				refPatch = function()
					return Promise.resolve({ patch = PatchSet.newEmpty() })
				end,
				disconnect = function() end,
			},
			twoWaySync = false,
		})
		local map = session.__instanceMap
		map:insert("ROOT", root)
		map:insert("FIRST", first)
		map:insert("SECOND", second)
		local decodedRoots = {}
		local deserialize = session.__deserializeInstances
		session.__deserializeInstances = function(self, encoded)
			local objects = deserialize(self, encoded)
			table.insert(decodedRoots, objects[1])
			return objects
		end
		local success, problem = pcall(function()
			local returned, failure = pcall(session.__replaceInstances, session, { "FIRST", "SECOND" }, function()
				assert(retained.Parent == first, "Injected partial replacement cancellation.")
			end)
			expect(returned).to.equal(false)
			expect(tostring(failure):find("Injected partial replacement cancellation", 1, true) ~= nil).to.equal(true)
			expect(#decodedRoots).to.equal(2)
			expect(map.fromIds.FIRST).to.equal(decodedRoots[1])
			expect(retained.Parent).to.equal(decodedRoots[1])
			expect(first.Parent).to.equal(root)
			expect(map.fromIds.SECOND).to.equal(second)
			expect(second.Parent).to.equal(root)
			expect(pcall(function()
				decodedRoots[2].Parent = root
			end)).to.equal(false)
		end)
		session:destroy()
		root:Destroy()
		template:Destroy()
		for _, decoded in decodedRoots do
			decoded:Destroy()
		end
		assert(success, problem)
	end)

	for _, failureBoundary in { "child transfer", "swap", "order restoration" } do
		it(`should retain unapplied fallback work after failed {failureBoundary}`, function()
			local PatchSet = require(script.Parent.PatchSet)
			local Selection = game:GetService("Selection")
			local Settings = require(script.Parent.Settings)
			local originalGet = Settings.get
			local originalSelection = Selection:Get()
			local root = Instance.new("Folder")
			root.Parent = workspace
			local before = Instance.new("Folder")
			before.Parent = root
			local original = Instance.new("Folder")
			original.Name = "Parent"
			original.Parent = root
			local after = Instance.new("Folder")
			after.Parent = root
			local child = Instance.new("Folder")
			child.Name = "Child"
			child.Parent = original
			local retained = Instance.new("Folder")
			retained.Parent = original
			local model = Instance.new("Folder")
			local contents = {}
			for id, instance in { PARENT = original, CHILD = child } do
				local serialized = Instance.new("Folder")
				serialized.Name = instance.Name
				serialized.Parent = model
				contents[id] = {
					modelContents = game:GetService("SerializationService"):SerializeInstancesAsync({ serialized }),
				}
			end
			local session = ServeSession.new({
				apiContext = {
					serialize = function()
						return Promise.resolve({ instances = contents })
					end,
					refPatch = function()
						return Promise.resolve({ patch = PatchSet.newEmpty() })
					end,
					disconnect = function() end,
				},
				twoWaySync = false,
			})
			-- Ordinary forward sync has no protected policy or confirmation revision.
			session.__syncDirection = "fs-to-studio"
			local instanceMap = session.__instanceMap
			instanceMap:insert("ROOT", root)
			instanceMap:insert("PARENT", original)
			instanceMap:insert("CHILD", child)
			instanceMap:insert("BEFORE", before)
			local reparent = instanceMap.applyStructuralProperty
			local failedReplacement
			local injected = false
			instanceMap.applyStructuralProperty = function(self, instance, property, parent)
				if not injected and property == "Parent" then
					local replacement = self.fromIds.PARENT
					if
						(failureBoundary == "child transfer" and instance == child and parent == replacement)
						or (failureBoundary == "swap" and instance == replacement and parent == root)
						or (failureBoundary == "order restoration" and instance == before and parent == root)
					then
						injected = true
						failedReplacement = replacement
						return false, "Injected reparent failure."
					end
				end
				return reparent(self, instance, property, parent)
			end
			local replacementSucceeded
			local replaceInstances = session.__replaceInstances
			session.__replaceInstances = function(self, ids, check)
				local success, unapplied = replaceInstances(self, ids, check)
				if #ids > 0 then
					replacementSucceeded = success
				end
				return success, unapplied
			end
			local observedUnapplied
			session:hookPostcommit(function(_patch, _map, unapplied)
				observedUnapplied = unapplied
			end)
			local success, problem = pcall(function()
				Settings.get = function(self, name)
					return if name == "enableSyncFallback" then true else originalGet(self, name)
				end
				Selection:Set({ original, child })
				local patch = PatchSet.newEmpty()
				for _, id in { "PARENT", "CHILD" } do
					table.insert(patch.updated, {
						id = id,
						-- Use a reflected read-only property to reach real fallback handling.
						changedProperties = { ClassName = { String = "Folder" } },
					})
				end
				session:__applyPatch(patch)
				task.wait()
				expect(injected).to.equal(true)
				expect(replacementSucceeded).to.equal(false)
				expect(#observedUnapplied.updated).to.equal(2)
				expect(observedUnapplied.updated[1].id).to.equal("PARENT")
				expect(observedUnapplied.updated[2].id).to.equal("CHILD")
				local replacement = instanceMap.fromIds.PARENT
				local replacedChild = instanceMap.fromIds.CHILD
				expect(replacedChild ~= child).to.equal(true)
				expect(replacedChild.Parent).to.equal(replacement)
				expect(retained.Parent).to.equal(replacement)
				if failureBoundary ~= "order restoration" then
					expect(replacement).to.equal(original)
					expect(failedReplacement.Parent).to.equal(nil)
					expect(instanceMap.fromInstances[failedReplacement]).to.equal(nil)
					expect(pcall(function()
						failedReplacement.Parent = root
					end)).to.equal(false)
					local children = root:GetChildren()
					expect(#children).to.equal(3)
					expect(children[1]).to.equal(before)
					expect(children[2]).to.equal(original)
					expect(children[3]).to.equal(after)
				else
					expect(replacement ~= original).to.equal(true)
				end
				local children = replacement:GetChildren()
				expect(#children).to.equal(2)
				expect(children[1]).to.equal(replacedChild)
				expect(children[2]).to.equal(retained)
				local selection = Selection:Get()
				expect(#selection).to.equal(2)
				expect(selection[1]).to.equal(replacement)
				expect(selection[2]).to.equal(replacedChild)
			end)
			Settings.get = originalGet
			Selection:Set(originalSelection)
			session:destroy()
			root:Destroy()
			original:Destroy()
			child:Destroy()
			model:Destroy()
			assert(success, problem)
		end)
	end

	it("should restore fallback replacements and retained children to their final authoritative parents", function()
		local InstanceMap = require(script.Parent.InstanceMap)
		local PatchSet = require(script.Parent.PatchSet)
		local createPatchSet = require(script.Parent.ChangeBatcher.createPatchSet)
		local root = Instance.new("Folder")
		local original = Instance.new("Folder")
		original.Name = "Parent"
		original.Parent = root
		local child = Instance.new("Folder")
		child.Parent = original
		local unmanaged = Instance.new("Folder")
		local reports = {}
		local instanceMap = InstanceMap.new(function(_, property)
			table.insert(reports, property)
		end)
		instanceMap.__isGameRunning = function()
			return false
		end
		instanceMap:insert("ROOT", root)
		instanceMap:insert("PARENT", original)
		instanceMap:insert("CHILD", child)

		local model = Instance.new("Folder")
		local serializedParent = Instance.new("Folder")
		serializedParent.Name = "Parent"
		serializedParent.Parent = model
		local contents = game:GetService("SerializationService"):SerializeInstancesAsync({ serializedParent })
		local session = sessionState({
			__instanceMap = instanceMap,
			__apiContext = {
				serialize = function()
					return Promise.resolve({ instances = { PARENT = { modelContents = contents } } })
				end,
				refPatch = function()
					return Promise.resolve({ patch = PatchSet.newEmpty() })
				end,
			},
			__reconciler = {
				applyPatch = function(_self, patch)
					return require(script.Parent.Reconciler.applyPatch)(instanceMap, patch)
				end,
			},
		}, ServeSession)
		local success, unapplied = session:__replaceInstances({ "PARENT" })
		expect(success).to.equal(true)
		for _, property in reports do
			expect(property == "Parent").to.equal(false)
		end
		expect(PatchSet.isEmpty(unapplied)).to.equal(true)
		local replacement = instanceMap.fromIds.PARENT
		expect(replacement ~= original).to.equal(true)
		expect(replacement.Parent).to.equal(root)
		expect(child.Parent).to.equal(replacement)
		expect(instanceMap.knownParents[replacement]).to.equal(root)
		expect(instanceMap.observedParents[replacement]).to.equal(root)
		expect(instanceMap.knownParents[child]).to.equal(replacement)
		expect(instanceMap.observedParents[child]).to.equal(replacement)
		expect(instanceMap.pausedUpdateInstances[child]).to.equal(true)
		instanceMap:unpauseAllInstances()
		replacement.Parent = unmanaged
		expect(PatchSet.isEmpty(createPatchSet(instanceMap, { [replacement] = { Parent = true } }))).to.equal(true)
		expect(replacement.Parent).to.equal(root)
		child.Parent = unmanaged
		expect(PatchSet.isEmpty(createPatchSet(instanceMap, { [child] = { Parent = true } }))).to.equal(true)
		expect(child.Parent).to.equal(replacement)
		expect(instanceMap.fromIds.CHILD).to.equal(child)
		instanceMap:stop()
		root:Destroy()
		original:Destroy()
		unmanaged:Destroy()
		model:Destroy()
	end)

	it("should reject initial changes with the current name parent and managed refs", function()
		local InstanceMap = require(script.Parent.InstanceMap)
		local PatchSet = require(script.Parent.PatchSet)
		local instanceMap = InstanceMap.new()
		local parent = Instance.new("Folder")
		local target = Instance.new("Folder")
		local instance = Instance.new("ObjectValue")
		instance.Name = "StudioName"
		instance.Parent = parent
		instance.Value = target
		instanceMap:insert("INSTANCE", instance)
		instanceMap:insert("PARENT", parent)
		instanceMap:insert("TARGET", target)
		local catchUp = PatchSet.newEmpty()
		catchUp.updated = {
			{
				id = "INSTANCE",
				changedName = "DiskName",
				changedParent = "OTHER",
				changedProperties = { Value = { Ref = "OTHER" } },
			},
		}
		local sent
		local session = sessionState({
			__instanceMap = instanceMap,
			__twoWaySync = true,
			__updateLoadingText = function() end,
			__userConfirmCallback = function()
				return "Reject"
			end,
			__reconciler = {
				hydrate = function() end,
				diff = function()
					return true, catchUp
				end,
			},
			__apiContext = {
				read = function()
					return Promise.resolve({ messageCursor = 1, instances = {} })
				end,
				setMessageCursor = function() end,
				write = function(_self, patch, _cursor, authority)
					sent = patch
					expect(authority).to.equal("Studio")
					return Promise.resolve({})
				end,
			},
		}, ServeSession)
		expect(session:__initialSync({ rootInstanceId = "ROOT" }):await()).to.equal(true)
		expect(sent.updated[1].changedName).to.equal("StudioName")
		expect(sent.updated[1].changedParent).to.equal("PARENT")
		expect(sent.updated[1].changedProperties.Value.Ref).to.equal("TARGET")
		-- A class-only rejection has nothing representable to encode.
		catchUp.updated = { { id = "INSTANCE", changedClassName = "Folder", changedProperties = {} } }
		expect(session:__initialSync({ rootInstanceId = "ROOT" }):await()).to.equal(true)
		expect(#sent.updated).to.equal(0)
		instanceMap:stop()
		parent:Destroy()
		target:Destroy()
	end)

	it("should report transport failures to the notification callback", function()
		local session = sessionState({
			__apiContext = {
				write = function()
					return Promise.reject("Connection lost")
				end,
			},
			__syncResults = {},
		}, ServeSession)
		local notification = nil
		session:setSyncResultCallback(function(status, result)
			notification = { status = status, result = result }
		end)
		session:__writePatch({ updated = {}, added = {}, removed = {} }):await()
		local results = session:getSyncResults()
		expect(#results).to.equal(1)
		expect(results[1].status).to.equal("Failed")
		expect(notification.status).to.equal("Failed")
		expect(notification.result.errors[1].message).to.equal("Connection lost")
	end)

	it("should keep one record per write that moves from pending to its outcome", function()
		local resolveWrite = nil
		local session = sessionState({
			__apiContext = {
				write = function()
					return Promise.new(function(resolve)
						resolveWrite = resolve
					end)
				end,
			},
			__syncResults = {},
		}, ServeSession)
		local patch = { updated = {}, added = {}, removed = {} }
		local write = session:__writePatch(patch)

		local pending = session:getSyncResults()
		expect(#pending).to.equal(1)
		expect(pending[1].status).to.equal("Pending")
		expect(pending[1].patch).to.equal(patch)

		resolveWrite({
			errors = {},
			accepted = { removed_instances = {}, added_instances = {}, updated_instances = {} },
			conflicts = { removed_instances = {}, added_instances = {}, updated_instances = {} },
		})
		write:await()

		local finished = session:getSyncResults()
		expect(#finished).to.equal(1)
		expect(finished[1].status).to.equal("Saved")
		expect(finished[1].patch).to.equal(patch)
		-- Callers get copies, so earlier snapshots don't change underneath them.
		expect(pending[1].status).to.equal("Pending")
	end)

	-- A write still waiting when the session stops is never sent, and it's
	-- reported as failed.
	it("should not send writes queued when the session stops", function()
		local settle = nil
		local started = {}
		local session = sessionState({
			__apiContext = {
				write = function(_self, patch)
					table.insert(started, patch.name)
					return Promise.new(function(resolve)
						settle = resolve
					end)
				end,
			},
			__syncResults = {},
		}, ServeSession)
		local first = session:__writePatch({ name = "first", updated = {}, added = {}, removed = {} })
		local second = session:__writePatch({ name = "second", updated = {}, added = {}, removed = {} })
		session.__status = ServeSession.Status.Disconnected
		settle(writeResult())
		first:await()
		second:await()
		expect(table.concat(started, ",")).to.equal("first")
		expect(session:getSyncResults()[2].status).to.equal("Failed")
	end)

	-- The server can announce a saved deletion before answering the write.
	-- An undo made before the announcement survives it and is created again,
	-- while a deletion that wasn't undone is applied as usual.
	it("should keep undone deletions when their announcement comes first", function()
		local InstanceMap = require(script.Parent.InstanceMap)
		for _, undone in { false, true } do
			local instanceMap = InstanceMap.new()
			local parent = Instance.new("Folder")
			local deleted = Instance.new("Folder")
			local child = Instance.new("Folder")
			child.Parent = deleted
			instanceMap:insert("PARENT", parent)
			instanceMap:insert("DELETED", deleted)
			instanceMap:insert("CHILD", child)
			local queued = {}
			local session = sessionState({
				__instanceMap = instanceMap,
				__pendingDeletions = { DELETED = deleted },
				__markBatchStart = function() end,
				__changeBatcher = {
					addChild = function(_self, instance)
						table.insert(queued, instance)
					end,
				},
			}, ServeSession)
			if undone then
				deleted.Parent = parent
			end
			local patch = { removed = { "DELETED" }, added = {}, updated = {} }

			session:__keepUndoneDeletions(patch)

			expect(#patch.removed).to.equal(if undone then 0 else 1)
			expect(instanceMap.fromIds.DELETED == nil).to.equal(undone)
			expect(instanceMap.fromInstances[child] == nil).to.equal(undone)
			expect(#queued).to.equal(if undone then 1 else 0)
			instanceMap:stop()
			parent:Destroy()
			deleted:Destroy()
		end
	end)

	-- A later write waits for the one before it, whether that one succeeds or
	-- fails, so an edit never reaches the server before the write that made
	-- its instance.
	it("should send writes one after another", function()
		for _, firstFails in { false, true } do
			local settle = {}
			local started = {}
			local session = sessionState({
				__apiContext = {
					write = function(_self, patch)
						table.insert(started, patch.name)
						return Promise.new(function(resolve, reject)
							settle[patch.name] = if firstFails and patch.name == "first" then reject else resolve
						end)
					end,
				},
				__syncResults = {},
			}, ServeSession)
			local first = session:__writePatch({ name = "first", updated = {}, added = {}, removed = {} })
			local second = session:__writePatch({ name = "second", updated = {}, added = {}, removed = {} })
			expect(table.concat(started, ",")).to.equal("first")

			settle.first(writeResult())
			first:await()
			expect(table.concat(started, ",")).to.equal("first,second")
			settle.second(writeResult())
			second:await()
		end
	end)

	it("should read a batched attribute map only when the batch is encoded", function()
		local session, part, control = propertySession("Part")
		local RbxDom = require(script.Parent.Parent.Packages.RbxDom)
		local original = RbxDom.findCanonicalPropertyDescriptor
		local reads = 0
		RbxDom.findCanonicalPropertyDescriptor = function(className, propertyName)
			local descriptor = original(className, propertyName)
			if descriptor and propertyName == "Attributes" then
				local observed = table.clone(descriptor)
				observed.read = function(_self, instance)
					reads += 1
					return descriptor:read(instance)
				end
				return observed
			end
			return descriptor
		end
		local success, problem = pcall(function()
			for index = 1, 64 do
				part:SetAttribute(`Key{index}`, index)
				session:__queueChange(part, "Attributes")
			end
			expect(reads).to.equal(0)
			local write = session:flushChanges()
			expect(reads).to.equal(1)
			local encoded = control.requests[1].updated[1].changedProperties.Attributes.Attributes
			expect(encoded.Key64 ~= nil).to.equal(true)
			local result = writeResult()
			result.messageCursor = 0
			control.settle[1](result)
			write:await()
		end)
		RbxDom.findCanonicalPropertyDescriptor = original
		session:stop()
		part:Destroy()
		assert(success, problem)
	end)

	for _, mixed in { false, true } do
		it(`should release an omitted property's guard in a mixed batch "{mixed}"`, function()
			local session, part, control = propertySession("Part")
			local RbxDom = require(script.Parent.Parent.Packages.RbxDom)
			local original = RbxDom.findCanonicalPropertyDescriptor
			part.Transparency = 0.5
			session:__queueChange(part, "Transparency")
			if mixed then
				part.Size = Vector3.new(5, 2, 2)
				session:__queueChange(part, "Size")
			end
			RbxDom.findCanonicalPropertyDescriptor = function(className, propertyName)
				local descriptor = original(className, propertyName)
				if descriptor and propertyName == "Transparency" then
					local unreadable = table.clone(descriptor)
					unreadable.read = function()
						return false, "The property cannot be read."
					end
					return unreadable
				end
				return descriptor
			end
			local success, problem = pcall(function()
				local write = session:flushChanges()
				local pending = session.__localPropertyEdits.EDITED
				expect(pending == nil or pending.Transparency == nil).to.equal(true)
				if mixed then
					expect(pending.Size ~= nil).to.equal(true)
					local result = writeResult()
					result.messageCursor = 0
					control.settle[1](result)
					write:await()
				else
					expect(write).to.equal(nil)
					expect(#control.requests).to.equal(0)
				end
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
			RbxDom.findCanonicalPropertyDescriptor = original
			session:stop()
			part:Destroy()
			assert(success, problem)
		end)
	end

	for _, names in { { "EmitterSize", "RollOffMinDistance" }, { "RollOffMinDistance", "EmitterSize" } } do
		it(`should protect "{names[1]}" edits from delayed "{names[2]}" echoes`, function()
			for _, stage in { "pending", "queued", "inflight", "answered" } do
				local session, sound, control = propertySession("Sound")
				local function edit(value)
					sound[names[1]] = value
					session:__queueChange(sound, names[1])
				end
				local function echo(value)
					session:__applyPatch({
						added = {},
						removed = {},
						updated = { { id = "EDITED", changedProperties = { [names[2]] = { Float32 = value } } } },
					})
				end
				local function answer(index, revision)
					local result = writeResult()
					result.messageCursor = revision
					control.settle[index](result)
				end
				local success, problem = pcall(function()
					edit(4)
					local first = session:flushChanges()
					edit(5)
					local second = if stage ~= "pending" then session:flushChanges() else nil
					if stage == "inflight" or stage == "answered" then
						answer(1, 1)
						first:await()
					end
					if stage == "answered" then
						answer(2, 2)
						second:await()
					end
					echo(4)
					expect(sound.RollOffMinDistance).to.equal(5)
					control.cursor = 1
					session:__releaseLocalProperties(control.cursor)
					if stage == "pending" or stage == "queued" then
						answer(1, 1)
						first:await()
					end
					if second == nil then
						second = session:flushChanges()
					end
					local encoded = control.requests[2].updated[1].changedProperties
					expect(encoded.RollOffMinDistance.Float32).to.equal(5)
					expect(encoded.EmitterSize).to.equal(nil)
					if stage ~= "answered" then
						answer(2, 2)
						second:await()
					end
					echo(5)
					control.cursor = 2
					session:__releaseLocalProperties(control.cursor)
					expect(sound.RollOffMinDistance).to.equal(5)
					expect(next(session.__localPropertyEdits)).to.equal(nil)
					echo(6)
					expect(sound.RollOffMinDistance).to.equal(6)
				end)
				session:stop()
				sound:Destroy()
				assert(success, `{stage} {tostring(problem)}`)
			end
		end)
	end

	it("should use one generation and encoding for canonical and alias signals in a batch", function()
		local session, sound, control = propertySession("Sound")
		local RbxDom = require(script.Parent.Parent.Packages.RbxDom)
		local original = RbxDom.findCanonicalPropertyDescriptor
		local reads = 0
		RbxDom.findCanonicalPropertyDescriptor = function(className, propertyName)
			local descriptor = original(className, propertyName)
			if descriptor and descriptor.name == "RollOffMinDistance" then
				local observed = table.clone(descriptor)
				observed.read = function(_self, instance)
					reads += 1
					return descriptor:read(instance)
				end
				return observed
			end
			return descriptor
		end
		local success, problem = pcall(function()
			sound.EmitterSize = 4
			session:__queueChange(sound, "EmitterSize")
			sound.RollOffMinDistance = 5
			session:__queueChange(sound, "RollOffMinDistance")
			local pending = session.__localPropertyEdits.EDITED
			expect(pending.EmitterSize).to.equal(nil)
			expect(pending.RollOffMinDistance ~= nil).to.equal(true)
			expect(reads).to.equal(0)
			local write = session:flushChanges()
			expect(reads).to.equal(1)
			local encoded = control.requests[1].updated[1].changedProperties
			expect(encoded.EmitterSize).to.equal(nil)
			expect(encoded.RollOffMinDistance.Float32).to.equal(5)
			local result = writeResult()
			result.messageCursor = 0
			control.settle[1](result)
			write:await()
			expect(next(session.__localPropertyEdits)).to.equal(nil)
		end)
		RbxDom.findCanonicalPropertyDescriptor = original
		session:stop()
		sound:Destroy()
		assert(success, problem)
	end)

	it("should release a canonical guard when an alias signal is omitted during encoding", function()
		local session, sound, control = propertySession("Sound")
		local RbxDom = require(script.Parent.Parent.Packages.RbxDom)
		local original = RbxDom.findCanonicalPropertyDescriptor
		sound.EmitterSize = 5
		session:__queueChange(sound, "EmitterSize")
		RbxDom.findCanonicalPropertyDescriptor = function(className, propertyName)
			local descriptor = original(className, propertyName)
			if descriptor and descriptor.name == "RollOffMinDistance" then
				local unreadable = table.clone(descriptor)
				unreadable.read = function()
					return false, "The property cannot be read."
				end
				return unreadable
			end
			return descriptor
		end
		local success, problem = pcall(function()
			expect(session:flushChanges()).to.equal(nil)
			expect(#control.requests).to.equal(0)
			expect(next(session.__localPropertyEdits)).to.equal(nil)
		end)
		RbxDom.findCanonicalPropertyDescriptor = original
		session:stop()
		sound:Destroy()
		assert(success, problem)
	end)

	it("should preserve newer script text across delayed Source echoes at every write stage", function()
		for _, className in { "ModuleScript", "Script", "LocalScript" } do
			for _, stage in { "pending", "queued", "inflight", "answered" } do
				local session, instance, control = propertySession(className)
				session.__applyPatch = function(_, patch)
					for _, update in patch.updated do
						if update.changedProperties.Source then
							instance.Source = update.changedProperties.Source.String
						end
					end
				end
				local function edit(text)
					instance.Source = text
					session:__queueChange(instance, "Source")
				end
				local function filter(text)
					return session:__protectLocalProperties({
						added = {},
						removed = {},
						updated = { { id = "EDITED", changedProperties = { Source = { String = text } } } },
					})
				end
				local function answer(index, revision)
					local result = writeResult()
					result.messageCursor = revision
					control.settle[index](result)
				end
				local success, problem = pcall(function()
					edit("return 'a'")
					local first = session:flushChanges()
					edit("return 'ab'")
					local second = if stage ~= "pending" then session:flushChanges() else nil
					if stage == "inflight" or stage == "answered" then
						answer(1, 1)
						first:await()
					end
					if stage == "answered" then
						answer(2, 2)
						second:await()
					end
					expect(#filter("return 'a'").updated).to.equal(0)
					control.cursor = 1
					session:__releaseLocalProperties(control.cursor)
					if stage == "pending" or stage == "queued" then
						answer(1, 1)
						first:await()
					end
					if second == nil then
						second = session:flushChanges()
					end
					expect(control.requests[2].updated[1].changedProperties.Source.String).to.equal("return 'ab'")
					if stage ~= "answered" then
						answer(2, 2)
						second:await()
					end
					filter("return 'ab'")
					control.cursor = 2
					session:__releaseLocalProperties(control.cursor)
					local external = filter("return 'filesystem'")
					expect(external.updated[1].changedProperties.Source.String).to.equal("return 'filesystem'")
				end)
				session:stop()
				instance:Destroy()
				assert(success, `{className} {stage} {tostring(problem)}`)
			end
		end
	end)

	it("should preserve only failed properties without an authoritative conflict", function()
		for _, errorId in { "EDITED", "OTHER" } do
			for _, property in { false, "Source", "Transparency" } do
				for _, conflictId in { false, "EDITED", "OTHER" } do
					for _, removed in { false, true } do
						local result = writeResult({
							{
								id = errorId,
								property = if property then property else nil,
								kind = "sourceSerializationDeferred",
								message = "The write could not be serialized",
							},
						})
						if conflictId then
							if removed then
								table.insert(result.conflicts.removed_instances, conflictId)
							else
								table.insert(result.conflicts.updated_instances, {
									id = conflictId,
									changed_properties = { Source = { String = "return 'disk'" } },
								})
							end
						end
						local expected = errorId == "EDITED" and property == "Source" and conflictId ~= "EDITED"
						expect(ServeSession.shouldPreserveFailedProperty(result, "EDITED", "Source")).to.equal(expected)
						expect(ServeSession.shouldPreserveFailedProperty(result, "EDITED", "Source")).to.equal(expected)
						result.errors[1].kind = nil
						expect(ServeSession.shouldPreserveFailedProperty(result, "EDITED", "Source")).to.equal(false)
					end
				end
			end
		end
	end)

	it("should preserve a deferred Source independently of another conflicted property", function()
		local result = writeResult({
			{
				id = "EDITED",
				kind = "sourceSerializationDeferred",
				property = "Source",
				message = "Unsaved draft",
			},
		})
		result.conflicts.updated_instances =
			{ { id = "EDITED", changed_properties = { Archivable = { Bool = true } } } }
		expect(ServeSession.shouldPreserveFailedProperty(result, "EDITED", "Source")).to.equal(true)
		result.conflicts.updated_instances[1].changed_properties.Source = { String = "return 'disk'" }
		expect(ServeSession.shouldPreserveFailedProperty(result, "EDITED", "Source")).to.equal(false)
	end)

	it("should retain an unsaved script draft after a serialization error without hiding later disk edits", function()
		for _, className in { "ModuleScript", "Script", "LocalScript" } do
			for _, responseFirst in { false, true } do
				local session, instance, control = propertySession(className)
				session.__applyPatch = function(_, patch)
					for _, update in patch.updated do
						if update.changedProperties.Source then
							instance.Source = update.changedProperties.Source.String
						end
					end
				end
				local success, problem = pcall(function()
					instance.Source = "local value ="
					session:__queueChange(instance, "Source")
					local write = session:flushChanges()
					local result = writeResult({
						{
							id = "EDITED",
							kind = "sourceSerializationDeferred",
							property = "Source",
							message = "Cannot safely reverse imports in incomplete source",
						},
					})
					result.messageCursor = 1
					if responseFirst then
						control.settle[1](result)
						write:await()
					end
					local filtered = session:__protectLocalProperties({
						added = {},
						removed = {},
						updated = {
							{ id = "EDITED", changedProperties = { Source = { String = "return 'previous save'" } } },
						},
					})
					expect(#filtered.updated).to.equal(0)
					control.cursor = 1
					session:__releaseLocalProperties(control.cursor)
					if not responseFirst then
						control.settle[1](result)
						write:await()
					end
					expect(instance.Source).to.equal("local value =")
					expect(session:getSyncResults()[1].status).to.equal("Failed")
					expect(next(session.__localPropertyEdits)).to.equal(nil)
					local external = session:__protectLocalProperties({
						added = {},
						removed = {},
						updated = {
							{ id = "EDITED", changedProperties = { Source = { String = "return 'external edit'" } } },
						},
					})
					expect(external.updated[1].changedProperties.Source.String).to.equal("return 'external edit'")
				end)
				session:stop()
				instance:Destroy()
				assert(success, `{className} {tostring(responseFirst)} {tostring(problem)}`)
			end
		end
	end)

	it(
		"should distinguish later filesystem Source from earlier echoes while a deferred response is in flight",
		function()
			for _, responseFirst in { false, true } do
				for _, laterSource in { false, true } do
					local session, instance, control = propertySession("ModuleScript")
					session.__applyPatch = function(_, patch)
						for _, update in patch.updated do
							if update.changedProperties.Source then
								instance.Source = update.changedProperties.Source.String
							end
						end
					end
					local success, problem = pcall(function()
						instance.Source = "local value ="
						session:__queueChange(instance, "Source")
						local write = session:flushChanges()
						local result = writeResult({
							{
								id = "EDITED",
								kind = "sourceSerializationDeferred",
								property = "Source",
								message = "The draft remains unsaved",
							},
						})
						result.messageCursor = 1
						if responseFirst then
							control.settle[1](result)
							write:await()
						end
						session:__protectLocalProperties({
							added = {},
							removed = {},
							updated = {
								{
									id = "EDITED",
									changedProperties = { Source = { String = "return 'previous save'" } },
								},
							},
						}, 1)
						session:__protectLocalProperties({
							added = {},
							removed = {},
							updated = {
								{
									id = if laterSource then "EDITED" else "OTHER",
									changedProperties = { Source = { String = "return 'external edit'" } },
								},
							},
						}, 2)
						control.cursor = 2
						session:__releaseLocalProperties(control.cursor)
						if not responseFirst then
							control.settle[1](result)
							write:await()
						end
						expect(instance.Source).to.equal(
							if laterSource then "return 'external edit'" else "local value ="
						)
						expect(session:getSyncResults()[1].status).to.equal("Failed")
						expect(next(session.__localPropertyEdits)).to.equal(nil)
					end)
					session:stop()
					instance:Destroy()
					assert(success, problem)
				end
			end
		end
	)

	it("should retain filesystem Source authority until a conflicted write is fully acknowledged", function()
		for _, responseFirst in { false, true } do
			local session, instance, control = propertySession("ModuleScript")
			session.__applyPatch = function(_, patch)
				for _, update in patch.updated do
					if update.changedProperties.Source then
						instance.Source = update.changedProperties.Source.String
					end
				end
			end
			local success, problem = pcall(function()
				instance.Source = "return 'Studio'"
				session:__queueChange(instance, "Source")
				local write = session:flushChanges()
				local result = writeResult(nil, {
					removed_instances = {},
					added_instances = {},
					updated_instances = { { id = "EDITED" } },
				})
				result.messageCursor = 1
				if responseFirst then
					control.settle[1](result)
					write:await()
				end
				local filtered = session:__protectLocalProperties({
					added = {},
					removed = {},
					updated = { { id = "EDITED", changedProperties = { Source = { String = "return 'Filesystem'" } } } },
				})
				expect(#filtered.updated).to.equal(0)
				expect(instance.Source).to.equal("return 'Studio'")
				control.cursor = 1
				session:__releaseLocalProperties(control.cursor)
				if not responseFirst then
					control.settle[1](result)
					write:await()
				end
				expect(instance.Source).to.equal("return 'Filesystem'")
				expect(session:getSyncResults()[1].status).to.equal("Conflicted")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
			session:stop()
			instance:Destroy()
			assert(success, problem)
		end
	end)

	it("should capture undelivered structure before an older acknowledgement releases its guard", function()
		for _, publicationFirst in { false, true } do
			forDeferredStructures(function(propertyName, session, _, control, field)
				local firstEntry = control.edit("DESTINATION")
				local first = session:flushChanges()
				if publicationFirst then
					control.publish("DESTINATION", 1)
				end
				control.assign("PROBE")
				control.cursor = 1
				control.answer(1, 1)
				first:await()
				if not publicationFirst then
					control.publish("DESTINATION", 1)
				end
				control.expectValue("PROBE")
				local newer = session.__localPropertyEdits.EDITED[propertyName]
				expect(newer ~= nil and newer ~= firstEntry).to.equal(true)
				expect(newer.cursor).to.equal(nil)
				control.deliver()
				control.deliver()
				expect(session.__localPropertyEdits.EDITED[propertyName]).to.equal(newer)
				local second = session:flushChanges()
				expect(control.requests[2].updated[1][field]).to.equal("PROBE")
				control.publish("PROBE", 2)
				control.cursor = 2
				control.answer(2, 2)
				second:await()
				control.expectValue("PROBE")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
		end
	end)

	it("should capture undelivered structure without a guard before independent disk validation", function()
		forDeferredStructures(function(propertyName, session, _, control, field)
			control.assign("DESTINATION")
			control.publish("DISK", 1)
			control.expectValue("DESTINATION")
			local entry = session.__localPropertyEdits.EDITED[propertyName]
			expect(entry ~= nil and entry.cursor == nil).to.equal(true)
			local write = session:flushChanges()
			expect(control.requests[1].updated[1][field]).to.equal("DESTINATION")
			control.cursor = 1
			control.answer(1, 1, {
				removed_instances = {},
				added_instances = {},
				updated_instances = {
					{
						id = "EDITED",
						changed_properties = {},
						[if propertyName == "Parent" then "changedParent" else "changed_name"] = "DISK",
					},
				},
			})
			write:await()
			control.expectValue("DISK")
			control.deliver()
			control.deliver()
			expect(next(session.__localPropertyEdits)).to.equal(nil)
			expect(session:getSyncResults()[1].status).to.equal("Conflicted")
		end)
	end)

	it("should recapture undelivered structure after a yielding precommit boundary", function()
		forDeferredStructures(function(propertyName, session, _, control)
			local resume
			local gate = Promise.new(function(resolve)
				resume = resolve
			end)
			local entered = false
			session:hookPrecommit(function()
				entered = true
				local resumed = gate:await()
				assert(resumed, "The withheld structural precommit did not resume.")
			end)
			local application = Promise.new(function(resolve, reject)
				local result = control.publish("PROBE", 1)
				if result ~= nil then
					result:andThen(resolve):catch(reject)
				else
					resolve()
				end
			end)
			expect(entered).to.equal(true)
			control.assign("DESTINATION")
			resume()
			local applied, err = application:await()
			assert(applied, tostring(err))
			control.expectValue("DESTINATION")
			expect(session.__localPropertyEdits.EDITED[propertyName] ~= nil).to.equal(true)
			control.deliver()
			local write = session:flushChanges()
			control.publish("DESTINATION", 2)
			control.cursor = 2
			control.answer(1, 2)
			write:await()
			control.expectValue("DESTINATION")
			expect(next(session.__localPropertyEdits)).to.equal(nil)
		end)
	end)

	it("should retain late undelivered structure if the engine boundary overtakes filtering", function()
		forDeferredStructures(function(_propertyName, session, _, control)
			local apply = session.__reconciler.applyPatch
			session.__reconciler.applyPatch = function(self, patch)
				control.assign("DESTINATION")
				return apply(self, patch)
			end
			local application = control.publish("PROBE", 1)
			expect(application ~= nil).to.equal(true)
			local applied = application:await()
			expect(applied).to.equal(false)
			control.expectValue("DESTINATION")
			expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
			expect(#control.requests).to.equal(0)
		end)
	end)

	it("should discard captured structure when its authoritative identity is removed", function()
		forDeferredStructures(function(_propertyName, session, instance, control)
			control.assign("DESTINATION")
			session:__applyPatch({ added = {}, removed = { "EDITED" }, updated = {} }, 1)
			expect(session.__instanceMap.fromIds.EDITED).to.equal(nil)
			expect(session.__localPropertyEdits.EDITED).to.equal(nil)
			local replacement = Instance.new("Actor")
			replacement.Parent = session.__instanceMap.fromIds.PROBE
			session.__instanceMap:insert("EDITED", replacement)
			session:__releaseLocalProperties(2)
			expect(replacement.Name).to.equal("Actor")
			expect(replacement.Parent).to.equal(session.__instanceMap.fromIds.PROBE)
			expect(instance.Parent).to.equal(nil)
		end)
	end)

	it("should not replay captured structure onto a class replacement", function()
		forDeferredStructures(function(_propertyName, session, instance, control)
			control.assign("DESTINATION")
			session:__applyPatch({
				added = {},
				removed = {},
				updated = {
					{
						id = "EDITED",
						changedClassName = "Folder",
						changedName = "Canonical",
						changedParent = "DISK",
						changedProperties = {},
					},
				},
			}, 1)
			local replacement = session.__instanceMap.fromIds.EDITED
			expect(replacement ~= instance).to.equal(true)
			expect(replacement.ClassName).to.equal("Folder")
			expect(replacement.Name).to.equal("Canonical")
			expect(replacement.Parent).to.equal(session.__instanceMap.fromIds.DISK)
			control.deliver()
			session:__releaseLocalProperties(2)
			expect(session.__localPropertyEdits.EDITED).to.equal(nil)
			expect(replacement.Name).to.equal("Canonical")
		end)
	end)

	it("should abandon reconciliation if deferred structural capture stops its session", function()
		forDeferredStructures(function(_propertyName, session, _, control)
			session.__instanceMap.onInstanceChanged = function()
				session:stop()
			end
			control.assign("DESTINATION")
			local application = control.publish("PROBE", 1)
			expect(application ~= nil).to.equal(true)
			local applied = application:await()
			expect(applied).to.equal(false)
			control.expectValue("DESTINATION")
			expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
			expect(control.cursor).to.equal(0)
			expect(#control.requests).to.equal(0)
		end)
	end)

	for _, propertyName in { "Parent", "Name" } do
		it(
			`should guard rapid {propertyName} generations through older acknowledgements and duplicate publications`,
			function()
				for _, order in { { false, false }, { false, true }, { true, false }, { true, true } } do
					local responseFirst, takeSecond = order[1], order[2]
					local session, instance, control, field = structuralSession(propertyName)
					local success, problem = pcall(function()
						local firstEntry = control.edit("DESTINATION")
						local first = session:flushChanges()
						local secondEntry = control.edit("PROBE")
						local second = if takeSecond then session:flushChanges() else nil
						if responseFirst then
							control.answer(1, 1)
							first:await()
						end
						for _ = 1, 2 do
							control.publish("DESTINATION", 1)
							control.expectValue("PROBE")
						end
						expect(firstEntry ~= nil and secondEntry ~= nil and firstEntry ~= secondEntry).to.equal(true)
						control.cursor = 1
						session:__releaseLocalProperties(1)
						if not responseFirst then
							control.answer(1, 1)
							first:await()
						end
						expect(session.__localPropertyEdits.EDITED[propertyName]).to.equal(secondEntry)
						expect(secondEntry.cursor).to.equal(nil)
						if second == nil then
							second = session:flushChanges()
						end
						expect(control.requests[2].updated[1][field]).to.equal("PROBE")
						expect(control.requests[2].updated[1].changedProperties[propertyName]).to.equal(nil)
						control.answer(2, 2)
						second:await()
						session:__finishLocalProperties(
							{ EDITED = { [propertyName] = firstEntry } },
							{ messageCursor = 1 }
						)
						expect(session.__localPropertyEdits.EDITED[propertyName]).to.equal(secondEntry)
						expect(secondEntry.cursor).to.equal(2)
						control.publish("PROBE", 2)
						control.cursor = 2
						session:__releaseLocalProperties(2)
						control.expectValue("PROBE")
						expect(next(session.__localPropertyEdits)).to.equal(nil)
						expect(instance.Parent ~= nil).to.equal(true)
					end)
					control.cleanup()
					assert(success, problem)
				end
			end
		)

		it(`should retain pending {propertyName} across same-identity ancestor moves and renames`, function()
			local session, _, control = structuralSession(propertyName)
			local success, problem = pcall(function()
				local entry = control.edit("DESTINATION")
				expect(entry ~= nil).to.equal(true)
				local write = session:flushChanges()
				session:__applyPatch({
					added = {},
					removed = {},
					updated = {
						{ id = "PROBE", changedName = "MovedProbe", changedParent = "DISK", changedProperties = {} },
					},
				}, 1)
				control.publish("PROBE", 2)
				control.expectValue("DESTINATION")
				expect(session.__localPropertyEdits.EDITED[propertyName]).to.equal(entry)
				control.answer(1, 3)
				write:await()
				control.publish("DESTINATION", 3)
				control.cursor = 3
				session:__releaseLocalProperties(3)
				control.expectValue("DESTINATION")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
			control.cleanup()
			assert(success, problem)
		end)

		it(
			`should release the exact independent disk {propertyName} after validation in either completion order`,
			function()
				for _, responseFirst in { false, true } do
					local session, _, control = structuralSession(propertyName)
					local success, problem = pcall(function()
						local entry = control.edit("DESTINATION")
						expect(entry ~= nil).to.equal(true)
						local write = session:flushChanges()
						local conflict = {
							removed_instances = {},
							added_instances = {},
							updated_instances = {
								{
									id = "EDITED",
									changed_properties = {},
									[if propertyName == "Parent" then "changedParent" else "changed_name"] = "DISK",
								},
							},
						}
						if responseFirst then
							control.answer(1, 2, conflict)
							write:await()
						end
						control.publish("DESTINATION", 1)
						control.publish("DISK", 2)
						control.expectValue("DESTINATION")
						expect(session.__localPropertyEdits.EDITED[propertyName]).to.equal(entry)
						control.cursor = 2
						session:__releaseLocalProperties(2)
						if not responseFirst then
							control.answer(1, 2, conflict)
							write:await()
						end
						control.expectValue("DISK")
						expect(next(session.__localPropertyEdits)).to.equal(nil)
					end)
					control.cleanup()
					assert(success, problem)
				end
			end
		)

		it(
			`should retain buffered {propertyName} authority when a newer generation is refused without republication`,
			function()
				local session, _, control = structuralSession(propertyName)
				local success, problem = pcall(function()
					control.edit("DESTINATION")
					local first = session:flushChanges()
					control.publish("DISK", 1)
					local newer = control.edit("PROBE")
					local second = session:flushChanges()
					control.cursor = 1
					control.answer(1, 1)
					first:await()
					expect(session.__localPropertyEdits.EDITED[propertyName]).to.equal(newer)
					control.expectValue("PROBE")
					control.answer(2, 1, {
						removed_instances = {},
						added_instances = {},
						updated_instances = { { id = "EDITED", changed_properties = {} } },
					})
					second:await()
					control.expectValue("DISK")
					expect(next(session.__localPropertyEdits)).to.equal(nil)
				end)
				control.cleanup()
				assert(success, problem)
			end
		)

		it(`should keep newer {propertyName} publications ahead of delayed buffered replay`, function()
			local session, _, control, field = structuralSession(propertyName)
			local success, problem = pcall(function()
				control.edit("DESTINATION")
				local write = session:flushChanges()
				control.publish("PROBE", 1)
				control.answer(1, 1)
				write:await()
				local resume
				session.__pendingSourcePatch = Promise.new(function(resolve)
					resume = resolve
				end)
				control.cursor = 1
				local replay = session:__releaseLocalProperties(1)
				local publication = control.publish("DISK", 2)
				local applied = {}
				session:hookPrecommit(function(patch)
					for _, update in patch.updated do
						if update.id == "EDITED" and update[field] ~= nil then
							table.insert(applied, update[field])
						end
					end
				end)
				resume()
				replay:await()
				publication:await()
				control.expectValue("DISK")
				expect(#applied).to.equal(1)
				expect(applied[1]).to.equal("DISK")
			end)
			control.cleanup()
			assert(success, problem)
		end)

		it(`should remember queued WebSocket {propertyName} receipts before an earlier replay completes`, function()
			local session, _, control, field = structuralSession(propertyName)
			local success, problem = pcall(function()
				local messages
				session.__apiContext.connect = function()
					return Promise.resolve({ projectName = "StructuralReceiptTest" })
				end
				session.__apiContext.connectWebSocket = function(_, handlers)
					messages = handlers.messages
					return Promise.resolve()
				end
				session.__apiContext.setMessageCursor = function(_, cursor)
					control.cursor = cursor
				end
				session.__initialSync = function()
					return Promise.resolve()
				end
				session:start()
				expect(messages ~= nil).to.equal(true)
				control.edit("DESTINATION")
				local write = session:flushChanges()
				control.publish("PROBE", 1)
				control.answer(1, 1)
				write:await()
				local resume
				session.__pendingSourcePatch = Promise.new(function(resolve)
					resume = resolve
				end)
				control.cursor = 1
				local replay = session:__releaseLocalProperties(1)
				session.__lastPublication = replay
				messages({
					messageCursor = 2,
					messages = {
						{
							added = {},
							removed = {},
							updated = { { id = "EDITED", [field] = "DISK", changedProperties = {} } },
						},
					},
				})
				local applied = {}
				session:hookPrecommit(function(patch)
					for _, update in patch.updated do
						if update.id == "EDITED" and update[field] ~= nil then
							table.insert(applied, update[field])
						end
					end
				end)
				resume()
				session.__lastPublication:await()
				control.expectValue("DISK")
				expect(#applied).to.equal(1)
				expect(applied[1]).to.equal("DISK")
				expect(control.cursor).to.equal(2)
				expect(session:getStatus()).to.equal(ServeSession.Status.Connected)
			end)
			control.cleanup()
			assert(success, problem)
		end)

		it(`should stop unknown {propertyName} transport without replaying an older buffered value`, function()
			local session, _, control = structuralSession(propertyName)
			local success, problem = pcall(function()
				local fail
				session.__apiContext.write = function()
					return Promise.new(function(_, reject)
						fail = reject
					end)
				end
				control.edit("DESTINATION")
				local write = session:flushChanges()
				control.publish("PROBE", 1)
				control.cursor = 1
				fail("The write outcome is unknown.")
				write:await()
				control.expectValue("DESTINATION")
				expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
				expect(session.__localPropertyEdits).to.equal(nil)
			end)
			control.cleanup()
			assert(success, problem)
		end)

		it(`should retain deferred {propertyName} intent through initial structural catch-up`, function()
			local session, instance, control = structuralSession(propertyName)
			local success, problem = pcall(function()
				session.__deferredChanges = {}
				instance[propertyName] = if propertyName == "Parent"
					then session.__instanceMap.fromIds.DESTINATION
					else "DESTINATION"
				session:__onInstanceChanged(instance, propertyName)
				expect(next(session.__localPropertyEdits)).to.equal(nil)
				session:__releaseDeferredChanges()
				local entry = session.__localPropertyEdits.EDITED[propertyName]
				expect(entry ~= nil).to.equal(true)
				control.publish("PROBE", 0)
				control.expectValue("DESTINATION")
				local write = session:flushChanges()
				control.publish("DESTINATION", 1)
				control.cursor = 1
				control.answer(1, 1)
				write:await()
				control.expectValue("DESTINATION")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
			control.cleanup()
			assert(success, problem)
		end)

		it(`should allow authoritative escape before ancestor removal without pinning {propertyName}`, function()
			for _, actualInstanceRemoval in { false, true } do
				local session, instance, control = structuralSession(propertyName)
				local success, problem = pcall(function()
					control.edit("DESTINATION")
					local write = session:flushChanges()
					local probe = session.__instanceMap.fromIds.PROBE
					session:__applyPatch({
						added = {},
						removed = { if actualInstanceRemoval then probe else "PROBE" },
						updated = {
							{
								id = "EDITED",
								changedName = "ServerSurvivor",
								changedParent = "DISK",
								changedProperties = {},
							},
						},
					}, 1)
					expect(session.__instanceMap.fromIds.EDITED).to.equal(instance)
					expect(instance.Parent).to.equal(session.__instanceMap.fromIds.DISK)
					expect(instance.Name).to.equal("ServerSurvivor")
					expect(next(session.__localPropertyEdits)).to.equal(nil)
					control.cursor = 1
					control.answer(1, 1)
					write:await()
				end)
				control.cleanup()
				assert(success, problem)
			end
		end)

		it(
			`should release the newest buffered {propertyName} cursor despite reordered duplicate announcements`,
			function()
				local session, _, control = structuralSession(propertyName)
				local success, problem = pcall(function()
					control.edit("DESTINATION")
					local write = session:flushChanges()
					control.publish("DISK", 2)
					control.publish("PROBE", 1)
					control.publish("PROBE", 1)
					control.expectValue("DESTINATION")
					control.cursor = 2
					control.answer(1, 2)
					write:await()
					control.expectValue("DISK")
					expect(next(session.__localPropertyEdits)).to.equal(nil)
					control.publish("PROBE", 3)
					control.expectValue("PROBE")
				end)
				control.cleanup()
				assert(success, problem)
			end
		)

		it(`should discard {propertyName} guards on same-ID class replacement`, function()
			local session, instance, control = structuralSession(propertyName)
			local success, problem = pcall(function()
				control.edit("DESTINATION")
				local write = session:flushChanges()
				control.publish("PROBE", 1)
				session:__applyPatch({
					added = {},
					removed = {},
					updated = {
						{
							id = "EDITED",
							changedClassName = "Folder",
							changedName = "ClassReplacement",
							changedProperties = {},
						},
					},
				}, 2)
				local replacement = session.__instanceMap.fromIds.EDITED
				expect(replacement == instance).to.equal(false)
				expect(replacement.Name).to.equal("ClassReplacement")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
				control.cursor = 2
				control.answer(1, 2)
				write:await()
				expect(replacement.Name).to.equal("ClassReplacement")
			end)
			control.cleanup()
			assert(success, problem)
		end)

		it(`should release explicit failed {propertyName} responses through exact server restoration`, function()
			local session, _, control = structuralSession(propertyName)
			local success, problem = pcall(function()
				control.edit("DESTINATION")
				local write = session:flushChanges()
				control.publish("DISK", 1)
				control.expectValue("DESTINATION")
				local result =
					writeResult({ { id = "EDITED", property = propertyName, message = "The field is excluded." } })
				result.messageCursor = 1
				control.cursor = 1
				control.settle[1](result)
				write:await()
				control.expectValue("DISK")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
				expect(session:getSyncResults()[1].status).to.equal("Failed")
				expect(session:getStatus() == ServeSession.Status.Disconnected).to.equal(false)
			end)
			control.cleanup()
			assert(success, problem)
		end)

		it(`should clear omitted and validated no-op {propertyName} generations without publications`, function()
			local session, instance, control, field = structuralSession(propertyName)
			local success, problem = pcall(function()
				local omitted = control.edit("DESTINATION")
				expect(omitted ~= nil).to.equal(true)
				local taken = session:__takeLocalPropertyEdits({ [instance] = { [propertyName] = true } })
				expect(taken.EDITED[propertyName]).to.equal(omitted)
				session:__finishOmittedLocalProperties({ added = {}, removed = {}, updated = {} }, taken)
				expect(next(session.__localPropertyEdits)).to.equal(nil)
				local newer = control.edit("PROBE")
				session:__finishOmittedLocalProperties(nil, taken)
				expect(session.__localPropertyEdits.EDITED[propertyName]).to.equal(newer)
				local write = session:flushChanges()
				expect(control.requests[1].updated[1][field]).to.equal("PROBE")
				control.answer(1, 0)
				write:await()
				control.expectValue("PROBE")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
			control.cleanup()
			assert(success, problem)
		end)

		it(`should discard pending {propertyName} on removal and never replay onto a replacement identity`, function()
			for _, replacement in { false, true } do
				local session, instance, control = structuralSession(propertyName)
				local success, problem = pcall(function()
					local entry = control.edit("DESTINATION")
					expect(entry ~= nil).to.equal(true)
					local write = session:flushChanges()
					control.publish("PROBE", 1)
					session:__applyPatch({
						added = if replacement
							then {
								EDITED = {
									Id = "EDITED",
									Parent = "DISK",
									Name = "ServerReplacement",
									ClassName = "Folder",
									Properties = {},
									Children = {},
								},
							}
							else {},
						removed = { "EDITED" },
						updated = {},
					}, 2)
					expect(next(session.__localPropertyEdits)).to.equal(nil)
					control.cursor = 2
					control.answer(1, 2)
					write:await()
					local current = session.__instanceMap.fromIds.EDITED
					if replacement then
						expect(current == instance).to.equal(false)
						expect(current.Name).to.equal("ServerReplacement")
						expect(current.Parent).to.equal(session.__instanceMap.fromIds.DISK)
					else
						expect(current).to.equal(nil)
					end
				end)
				control.cleanup()
				assert(success, problem)
			end
		end)
	end

	it("should restore confirmed ancestry before an authoritative move reverses a pending optimistic edge", function()
		for _, responseFirst in { false, true } do
			local session, actor, control = structuralSession("Parent")
			local success, problem = pcall(function()
				control.edit("DESTINATION")
				local write = session:flushChanges()
				local conflict = {
					removed_instances = {},
					added_instances = {},
					updated_instances = { { id = "EDITED", changedParent = "PROBE", changed_properties = {} } },
				}
				if responseFirst then
					control.answer(1, 2, conflict)
					write:await()
				end
				local destination = session.__instanceMap.fromIds.DESTINATION
				local apply = session.__reconciler.applyPatch
				session.__reconciler.applyPatch = function(self, patch)
					local unapplied = apply(self, patch)
					expect(#unapplied.updated).to.equal(0)
					return unapplied
				end
				session:__applyPatch({
					added = {},
					removed = {},
					updated = {
						{ id = "DESTINATION", changedParent = "EDITED", changedProperties = {} },
					},
				}, 1)
				expect(destination.Parent).to.equal(actor)
				control.expectValue("PROBE")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
				control.publish("PROBE", 2)
				control.cursor = 2
				if not responseFirst then
					control.answer(1, 2, conflict)
					write:await()
				end
				expect(destination.Parent).to.equal(actor)
				control.expectValue("PROBE")
				expect(session:getStatus() == ServeSession.Status.Disconnected).to.equal(false)
			end)
			control.cleanup()
			assert(success, problem)
		end
	end)

	it("should use the packet's exact Parent correction before reversing a buffered optimistic edge", function()
		local session, actor, control = structuralSession("Parent")
		local success, problem = pcall(function()
			control.edit("DESTINATION")
			local write = session:flushChanges()
			control.publish("DESTINATION", 1)
			local destination = session.__instanceMap.fromIds.DESTINATION
			local apply = session.__reconciler.applyPatch
			session.__reconciler.applyPatch = function(self, patch)
				local unapplied = apply(self, patch)
				expect(#unapplied.updated).to.equal(0)
				return unapplied
			end
			session:__applyPatch({
				added = {},
				removed = {},
				updated = {
					{ id = "DESTINATION", changedParent = "EDITED", changedProperties = {} },
					{ id = "EDITED", changedParent = "DISK", changedProperties = {} },
				},
			}, 2)
			control.expectValue("DISK")
			expect(destination.Parent).to.equal(actor)
			expect(next(session.__localPropertyEdits)).to.equal(nil)
			control.cursor = 2
			control.answer(1, 2)
			write:await()
			control.expectValue("DISK")
			expect(destination.Parent).to.equal(actor)
		end)
		control.cleanup()
		assert(success, problem)
	end)

	it("should stop an unprovable structural cycle without losing local ancestry or consuming its cursor", function()
		local session, actor, control = structuralSession("Parent")
		local success, problem = pcall(function()
			control.edit("DESTINATION")
			control.publish("DESTINATION", 1)
			local destination = session.__instanceMap.fromIds.DESTINATION
			local publication = session:__applyPatch({
				added = {},
				removed = {},
				updated = {
					{ id = "DESTINATION", changedParent = "EDITED", changedProperties = {} },
				},
			}, 2)
			local applied = publication:await()
			expect(applied).to.equal(false)
			expect(actor.Parent).to.equal(destination)
			expect(destination.Parent == actor).to.equal(false)
			expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
			expect(session.__localPropertyEdits).to.equal(nil)
			expect(control.cursor).to.equal(0)
		end)
		control.cleanup()
		assert(success, problem)
	end)

	it("should stop a reversing publication before it rewrites an unencoded Parent intention", function()
		local session, actor, control = structuralSession("Parent")
		local success, problem = pcall(function()
			control.edit("DESTINATION")
			local destination = session.__instanceMap.fromIds.DESTINATION
			local publication = session:__applyPatch({
				added = {},
				removed = {},
				updated = {
					{ id = "DESTINATION", changedParent = "EDITED", changedProperties = {} },
				},
			}, 1)
			expect(publication ~= nil).to.equal(true)
			expect(publication:await()).to.equal(false)
			expect(actor.Parent).to.equal(destination)
			expect(destination.Parent == actor).to.equal(false)
			expect(session:getStatus()).to.equal(ServeSession.Status.Disconnected)
			expect(session.__localPropertyEdits).to.equal(nil)
			expect(#control.requests).to.equal(0)
			expect(control.cursor).to.equal(0)
		end)
		control.cleanup()
		assert(success, problem)
	end)

	it("should prune structural guards after identity replacement during a nonstructural reconciliation", function()
		for _, propertyName in { "Parent", "Name" } do
			local session, instance, control = structuralSession(propertyName)
			local success, problem = pcall(function()
				control.edit("DESTINATION")
				local write = session:flushChanges()
				local replacement = Instance.new("Actor")
				replacement.Name = "FallbackReplacement"
				replacement.Parent = session.__instanceMap.fromIds.DISK
				session.__reconciler.applyPatch = function()
					session.__instanceMap:insert("EDITED", replacement)
					return { added = {}, removed = {}, updated = {} }
				end
				session:__applyPatch({
					added = {},
					removed = {},
					updated = { { id = "EDITED", changedProperties = { Archivable = { Bool = true } } } },
				}, 1)
				expect(session.__instanceMap.fromIds.EDITED == instance).to.equal(false)
				expect(next(session.__localPropertyEdits)).to.equal(nil)
				control.answer(1, 0)
				write:await()
				expect(replacement.Name).to.equal("FallbackReplacement")
				expect(replacement.Parent).to.equal(session.__instanceMap.fromIds.DISK)
			end)
			control.cleanup()
			assert(success, problem)
		end
	end)

	it("should not capture held context or observe Source for filesystem-only notifications", function()
		local cursorReads = 0
		local session = ServeSession.new({
			twoWaySync = false,
			apiContext = {
				getMessageCursor = function()
					cursorReads += 1
					return 1
				end,
				disconnect = function() end,
			},
		})
		local instance = Instance.new("ModuleScript")
		local success, problem = pcall(function()
			session:__onInstanceChanged(instance, "Parent")
			session:__onInstanceChanged(instance, "Source")
			session:__onChildAdded(instance)
			expect(session:flushChanges()).to.equal(nil)
			expect(cursorReads).to.equal(0)
			expect(next(session.__instanceMap.sourceConnections)).to.equal(nil)
			expect(next(session.__changeBatcher.__detached)).to.equal(nil)
			expect(session.__changeBatcher.__pendingContext).to.equal(nil)
			expect(session.__pendingWriteCursor).to.equal(nil)
		end)
		session:stop()
		instance:Destroy()
		assert(success, problem)
	end)

	local function heldSession()
		local session, instance, control = structuralSession("Parent")
		local batcher = session.__changeBatcher
		control.now, control.contexts = 0, {}
		batcher.__detachGrace = 3
		batcher.__clock = function()
			return control.now
		end
		local write = session.__apiContext.write
		session.__apiContext.write = function(api, patch, cursor, authority, operation, predecessor)
			table.insert(control.contexts, { cursor = cursor, predecessor = predecessor })
			return write(api, patch, cursor, authority, operation, predecessor)
		end
		control.detach = function(target)
			target.Parent = nil
			session:__queueChange(target, "Parent")
		end
		return session, instance, control
	end

	it(
		"should merge held context with reattachment and later held properties without rebasing unrelated batches",
		function()
			local session, instance, control = heldSession()
			local success, problem = pcall(function()
				control.cursor = 2
				control.detach(instance)
				instance.Name = "HeldName"
				session:__queueChange(instance, "Name")
				expect(session:flushChanges()).to.equal(nil)
				expect(session.__writeHead).to.equal(nil)
				expect(next(session.__writeTickets)).to.equal(nil)
				control.cursor = 5
				instance.Name = "NewerHeldName"
				session:__queueChange(instance, "Name")
				-- A later property notification still belongs to the held instance.
				expect(session:flushChanges()).to.equal(nil)
				control.cursor = 8
				control.edit("DESTINATION")
				local reattached = session:flushChanges()
				expect(control.contexts[1].cursor).to.equal(2)
				expect(control.requests[1].updated[1].changedName).to.equal("NewerHeldName")
				expect(control.requests[1].updated[1].changedParent).to.equal("DESTINATION")
				control.answer(1, 8)
				reattached:await()
				expect(next(session.__changeBatcher.__detached)).to.equal(nil)
				control.cursor = 9
				instance.Name = "Independent"
				session:__queueChange(instance, "Name")
				local independent = session:flushChanges()
				expect(control.contexts[2].cursor).to.equal(9)
				control.answer(2, 9)
				independent:await()
			end)
			control.cleanup()
			assert(success, problem)
		end
	)

	it("should retain held context and a later Source edit until the script reattaches", function()
		local session, instance, control = propertySession("ModuleScript")
		local root = Instance.new("Folder")
		local success, problem = pcall(function()
			local map, batcher = session.__instanceMap, session.__changeBatcher
			map.onChildAdded = nil
			map:insert("ROOT", root)
			instance.Parent = root
			map.knownParents[instance], map.observedParents[instance] = root, root
			local now, sentCursor = 0, nil
			batcher.__detachGrace = 3
			batcher.__clock = function()
				return now
			end
			local write = session.__apiContext.write
			session.__apiContext.write = function(api, patch, cursor)
				sentCursor = cursor
				return write(api, patch)
			end
			control.cursor = 1
			instance.Parent = nil
			session:__queueChange(instance, "Parent")
			expect(session:flushChanges()).to.equal(nil)
			control.cursor = 3
			instance.Source = "return 'held edit'"
			session:__queueChange(instance, "Source")
			expect(session:flushChanges()).to.equal(nil)
			expect(#control.requests).to.equal(0)
			expect(session.__sourceDrafts.EDITED.Source).to.equal("return 'held edit'")
			control.cursor, now = 5, 1
			instance.Parent = root
			session:__queueChange(instance, "Parent")
			local reattached = session:flushChanges()
			expect(sentCursor).to.equal(1)
			expect(control.requests[1].updated[1].changedProperties.Source.String).to.equal("return 'held edit'")
			local result = writeResult()
			result.messageCursor = 5
			control.settle[1](result)
			reattached:await()
			expect(session.__sourceDrafts.EDITED).to.equal(nil)
		end)
		session:stop()
		instance:Destroy()
		root:Destroy()
		assert(success, problem)
	end)

	for _, mixed in { false, true } do
		it(`should preserve held context dependencies through expiry with mixed changes {mixed}`, function()
			local session, instance, control = heldSession()
			local success, problem = pcall(function()
				local peer = session.__instanceMap.fromIds.PROBE
				peer.Name = "First"
				session:__queueChange(peer, "Name")
				local first = session:flushChanges()
				control.cursor = 1
				control.detach(instance)
				expect(session:flushChanges()).to.equal(nil)
				expect(#control.requests).to.equal(1)
				local result = writeResult()
				result.messageCursor, result.acknowledgement = 1, "first-proof"
				control.settle[1](result)
				first:await()
				-- An independent later write is not a predecessor of the held deletion.
				peer.Name = "Second"
				session:__queueChange(peer, "Name")
				local second = session:flushChanges()
				result = writeResult()
				result.messageCursor, result.acknowledgement = 2, "second-proof"
				control.settle[2](result)
				second:await()
				control.cursor = 4
				if mixed then
					peer.Name = "Mixed"
					session:__queueChange(peer, "Name")
				end
				control.now = 3
				local deletion = session:flushChanges()
				expect(control.contexts[3].cursor).to.equal(1)
				expect(control.contexts[3].predecessor).to.equal("first-proof")
				expect(control.requests[3].removed[1]).to.equal("EDITED")
				expect(#control.requests[3].updated).to.equal(if mixed then 1 else 0)
				control.answer(3, 4)
				deletion:await()
			end)
			control.cleanup()
			assert(success, problem)
		end)
	end

	it("should intersect held context with an unrelated intent that predates every write ticket", function()
		local session, instance, control = heldSession()
		local success, problem = pcall(function()
			control.detach(instance)
			expect(session:flushChanges()).to.equal(nil)
			local peer = session.__instanceMap.fromIds.PROBE
			peer.Name = "Independent"
			session:__queueChange(peer, "Name")
			local first = session:flushChanges()
			local result = writeResult()
			result.acknowledgement = "unrelated-proof"
			control.settle[1](result)
			first:await()
			control.cursor, control.now = 5, 3
			peer.Name = "Mixed"
			session:__queueChange(peer, "Name")
			local deletion = session:flushChanges()
			expect(control.contexts[2].cursor).to.equal(0)
			expect(control.contexts[2].predecessor).to.equal(nil)
			control.answer(2, 5)
			deletion:await()
		end)
		control.cleanup()
		assert(success, problem)
	end)

	it(
		"should retain separate held contexts for staggered detachments and discard removed or replaced targets",
		function()
			for _, retire in { "none", "removed", "replaced" } do
				local session, instance, control = heldSession()
				local success, problem = pcall(function()
					local map = session.__instanceMap
					local peer = map.fromIds.DISK
					control.cursor = 1
					control.detach(instance)
					session:flushChanges()
					control.cursor, control.now = 2, 1
					control.detach(peer)
					session:flushChanges()
					if retire ~= "none" then
						map:removeId("EDITED")
						if retire == "replaced" then
							map:insert("EDITED", Instance.new("Folder"))
						end
					end
					control.cursor, control.now = 10, 3
					local first = session:flushChanges()
					if retire == "none" then
						expect(control.contexts[1].cursor).to.equal(1)
						expect(control.requests[1].removed[1]).to.equal("EDITED")
						control.answer(1, 10)
						first:await()
					else
						expect(first).to.equal(nil)
					end
					control.now = 4
					local second = session:flushChanges()
					local index = if retire == "none" then 2 else 1
					expect(control.contexts[index].cursor).to.equal(2)
					expect(control.requests[index].removed[1]).to.equal("DISK")
					control.answer(index, 10)
					second:await()
					expect(next(session.__changeBatcher.__detached)).to.equal(nil)
				end)
				local replacement = session.__instanceMap.fromIds.EDITED
				control.cleanup()
				if replacement ~= nil and replacement ~= instance then
					replacement:Destroy()
				end
				assert(success, problem)
			end
		end
	)

	for _, release in { "expiry", "callback", "reattach" } do
		it(
			`should accept a newly held deletion after an observed disk edit at the {release} release boundary`,
			function()
				local session, instance, control = heldSession()
				local second = session.__instanceMap.fromIds.DISK
				local success, problem = pcall(function()
					local map, batcher = session.__instanceMap, session.__changeBatcher
					session.__twoWaySyncAuthority = "Filesystem"
					if release == "callback" then
						batcher.__onDetachmentExpired = function(target, properties)
							for name in properties do
								batcher:add(target, name)
							end
						end
					end
					control.cursor = 1
					control.detach(instance)
					expect(session:flushChanges()).to.equal(nil)
					local applied = Promise.resolve(session:__applyPatch({
						added = {},
						removed = {},
						updated = { { id = "DISK", changedName = "ObservedDiskEdit", changedProperties = {} } },
					}, 5)):await()
					expect(applied).to.equal(true)
					control.cursor = 5
					expect(second.Name).to.equal("ObservedDiskEdit")
					expect(map.fromIds.DISK).to.equal(second)
					control.cursor, control.now = 10, 3
					expect(batcher.__detached[second]).to.equal(nil)
					control.detach(second)
					if release == "reattach" then
						instance.Parent = map.fromIds.PROBE
					end
					local first = session:flushChanges()
					expect(#control.requests).to.equal(1)
					expect(control.contexts[1].cursor).to.equal(1)
					control.answer(1, 10)
					expect(first:await()).to.equal(true)
					local diskExists = true
					-- Model the Filesystem conflict contract only at the API boundary. The
					-- observed edit predates this deletion, so the server must accept it.
					session.__apiContext.write = function(_, patch, cursor, authority)
						table.insert(control.requests, patch)
						table.insert(control.contexts, { cursor = cursor })
						expect(patch.removed[1]).to.equal("DISK")
						expect(authority).to.equal("Filesystem")
						local result = writeResult()
						result.messageCursor = 15
						if cursor < 5 then
							result.conflicts.removed_instances = { "DISK" }
						else
							diskExists = false
							result.accepted.removed_instances = { "DISK" }
						end
						return Promise.resolve(result)
					end
					control.cursor, control.now = 15, 6
					expect(session:flushChanges():await()).to.equal(true)
					expect(session:getSyncResults()[2].status).to.equal("Saved")
					expect(diskExists).to.equal(false)
					expect(control.contexts[2].cursor).to.equal(10)
					expect(map.fromIds.DISK).to.equal(nil)
					expect(next(batcher.__detached)).to.equal(nil)
				end)
				control.cleanup()
				second:Destroy()
				assert(success, problem)
			end
		)

		for _, invariant in { "released lineage", "new held lineage" } do
			it(`should preserve {invariant} when all fresh intent is held at the {release} release boundary`, function()
				local session, instance, control = heldSession()
				local second = session.__instanceMap.fromIds.DISK
				local success, problem = pcall(function()
					local map, batcher = session.__instanceMap, session.__changeBatcher
					if release == "callback" then
						batcher.__onDetachmentExpired = function(target, properties)
							for name in properties do
								batcher:add(target, name)
							end
						end
					end
					-- Use real ticket resolution with disjoint valid histories. Neither
					-- intent can borrow the other's proof merely by sharing a flush.
					local firstProof = session:__newWriteTicket({ false })
					session:__resolveWriteTicket(firstProof, "held-proof")
					session:__completeWriteTicket(firstProof)
					control.cursor = 1
					control.detach(instance)
					expect(session:flushChanges()).to.equal(nil)
					expect(session.__writeHead).to.equal(firstProof)
					local freshProof = session:__newWriteTicket({ false })
					session:__resolveWriteTicket(freshProof, "fresh-proof")
					session:__completeWriteTicket(freshProof)
					control.cursor, control.now = 10, 3
					expect(batcher.__detached[second]).to.equal(nil)
					control.detach(second)
					if release == "reattach" then
						-- No fresh Parent notification is queued for the first instance.
						-- Only its original held Parent is emitted by the release.
						instance.Parent = map.fromIds.PROBE
					end
					local first = session:flushChanges()
					expect(#control.requests).to.equal(1)
					expect(#control.requests[1].removed).to.equal(if release == "reattach" then 0 else 1)
					expect(#control.requests[1].updated).to.equal(if release == "reattach" then 1 else 0)
					if invariant == "released lineage" then
						expect(control.contexts[1].predecessor).to.equal("held-proof")
					end
					control.answer(1, 10)
					expect(first:await()).to.equal(true)
					control.cursor, control.now = 15, 6
					local deletion = session:flushChanges()
					expect(control.requests[2].removed[1]).to.equal("DISK")
					if invariant == "new held lineage" then
						expect(control.contexts[2].predecessor).to.equal("fresh-proof")
					end
					control.answer(2, 15)
					expect(deletion:await()).to.equal(true)
					expect(next(batcher.__detached)).to.equal(nil)
					expect(next(session.__writeTickets)).to.equal(nil)
				end)
				control.cleanup()
				second:Destroy()
				assert(success, problem)
			end)
		end
	end

	it("should retain held context across suspension and release it on permanent disconnect", function()
		for _, resume in { false, true } do
			local session, instance, control = heldSession()
			local success, problem = pcall(function()
				control.cursor = 2
				control.detach(instance)
				session:flushChanges()
				session.__resumeKey = "retained-session"
				session:stop()
				control.cursor, control.now = 8, 10
				expect(session:flushChanges()).to.equal(nil)
				expect(session.__changeBatcher.__detached[instance] ~= nil).to.equal(true)
				if resume then
					session:resume(session.__apiContext, nil)
					session.__status = ServeSession.Status.Connected
					session.__suspended, session.__changeBatcher.__suspended = nil, nil
					local deletion = session:flushChanges()
					expect(control.contexts[1].cursor).to.equal(2)
					control.answer(1, 8)
					deletion:await()
				end
				session:destroy()
				expect(next(session.__changeBatcher.__detached)).to.equal(nil)
				expect(session.__changeBatcher.__pendingContext).to.equal(nil)
			end)
			session:destroy()
			control.cleanup()
			assert(success, problem)
		end
	end)

	-- A detachment that ends before the grace period is a move through the real
	-- session path: one Parent write, the instance stays tracked, and no deletion.
	it("should send a held detachment that is reattached as a single move", function()
		for _, sameParent in { false, true } do
			local session, instance, control = structuralSession("Parent")
			local success, problem = pcall(function()
				local batcher = session.__changeBatcher
				local now = 0
				batcher.__detachGrace = 3
				batcher.__clock = function()
					return now
				end
				instance.Parent = nil
				session:__queueChange(instance, "Parent")
				expect(session:flushChanges()).to.equal(nil)
				expect(#control.requests).to.equal(0)
				now = 1
				control.edit(if sameParent then "PROBE" else "DESTINATION")
				local write = session:flushChanges()
				-- Returning to the original parent still sends the Parent, which the
				-- server treats as already satisfied.
				expect(#control.requests).to.equal(1)
				local request = control.requests[1]
				expect(#request.removed).to.equal(0)
				expect(request.updated[1].changedParent).to.equal(if sameParent then "PROBE" else "DESTINATION")
				control.answer(1, 1)
				write:await()
				expect(session.__instanceMap.fromIds.EDITED).to.equal(instance)
				expect(next(batcher.__detached)).to.equal(nil)
			end)
			control.cleanup()
			assert(success, `Same parent {sameParent} failed. {tostring(problem)}`)
		end
	end)

	it("should send a held detachment as a deletion once the grace period ends", function()
		local session, instance, control = structuralSession("Parent")
		local success, problem = pcall(function()
			local batcher = session.__changeBatcher
			local now = 0
			batcher.__detachGrace = 3
			batcher.__clock = function()
				return now
			end
			instance.Parent = nil
			session:__queueChange(instance, "Parent")
			expect(session:flushChanges()).to.equal(nil)
			now = 2.9
			expect(session:flushChanges()).to.equal(nil)
			expect(#control.requests).to.equal(0)
			now = 3
			local write = session:flushChanges()
			expect(#control.requests).to.equal(1)
			expect(control.requests[1].removed[1]).to.equal("EDITED")
			local result = writeResult()
			result.accepted.removed_instances = { "EDITED" }
			control.settle[1](result)
			write:await()
			expect(session.__instanceMap.fromIds.EDITED).to.equal(nil)
		end)
		control.cleanup()
		assert(success, problem)
	end)

	for _, invariant in { "original cursor", "protected filesystem edit" } do
		it(`should retain the held deletion's {invariant} across a processed Source publication`, function()
			local session, instance, control = sourceRecoverySession()
			local root = Instance.new("Folder")
			local success, problem = pcall(function()
				local map, batcher = session.__instanceMap, session.__changeBatcher
				map.onChildAdded = nil
				map:insert("ROOT", root)
				instance.Parent = root
				map.knownParents[instance], map.observedParents[instance] = root, root
				session.__twoWaySyncAuthority = "Filesystem"
				local now, messages = 0, nil
				batcher.__detachGrace = 3
				batcher.__clock = function()
					return now
				end
				session.__apiContext.connect = function()
					return Promise.resolve({ projectName = "HeldDeletionTest" })
				end
				session.__apiContext.connectWebSocket = function(_, handlers)
					messages = handlers.messages
					return Promise.resolve()
				end
				session.__apiContext.setMessageCursor = function(_, cursor)
					control.cursor = cursor
				end
				session.__initialSync = function()
					return Promise.resolve()
				end
				-- Model the server's Filesystem removal conflict at the transport boundary.
				-- A cursor covering the disk edit would incorrectly authorize this deletion.
				local diskSource = "return 'disk edit'"
				local sentCursor, sentAuthority
				session.__apiContext.write = function(_, patch, cursor, authority)
					table.insert(control.requests, patch)
					sentCursor, sentAuthority = cursor, authority
					local result = writeResult()
					result.messageCursor = 1
					if authority == "Filesystem" and cursor < 1 then
						result.conflicts.removed_instances = { "EDITED" }
					else
						diskSource = nil
						result.accepted.removed_instances = { "EDITED" }
					end
					return Promise.resolve(result)
				end
				session:start()
				expect(messages ~= nil).to.equal(true)
				instance.Parent = nil
				session:__queueChange(instance, "Parent")
				expect(session:flushChanges()).to.equal(nil)
				expect(#control.requests).to.equal(0)
				messages({ messageCursor = 1, messages = { sourcePublication(diskSource) } })
				local applied = session.__lastPublication:await()
				expect(applied).to.equal(true)
				expect(control.cursor).to.equal(1)
				expect(control.text).to.equal(diskSource)
				now = 3
				local completed = session:flushChanges():await()
				expect(completed).to.equal(true)
				expect(#control.requests).to.equal(1)
				expect(control.requests[1].removed[1]).to.equal("EDITED")
				expect(sentAuthority).to.equal("Filesystem")
				if invariant == "original cursor" then
					expect(sentCursor).to.equal(0)
				else
					expect(diskSource).to.equal("return 'disk edit'")
					expect(session:getSyncResults()[1].status).to.equal("Conflicted")
					expect(map.fromIds.EDITED).to.equal(instance)
				end
			end)
			session:stop()
			instance:Destroy()
			root:Destroy()
			assert(success, problem)
		end)
	end

	it("should transfer a nil Parent intent to deletion without replaying its buffered old parent", function()
		local session, instance, control = structuralSession("Parent")
		local success, problem = pcall(function()
			control.edit("DESTINATION")
			control.publish("DISK", 1)
			instance.Parent = nil
			session:__queueChange(instance, "Parent")
			local write = session:flushChanges()
			expect(control.requests[1].removed[1]).to.equal("EDITED")
			expect(instance.Parent).to.equal(nil)
			expect(next(session.__localPropertyEdits)).to.equal(nil)
			local result = writeResult()
			result.accepted.removed_instances = { "EDITED" }
			control.settle[1](result)
			write:await()
			expect(instance.Parent).to.equal(nil)
			expect(session.__instanceMap.fromIds.EDITED).to.equal(nil)
			expect(session.__changeBatcher:isEmpty()).to.equal(true)
		end)
		control.cleanup()
		assert(success, problem)
	end)

	it("should clear Parent guards when the real encoder restores an unmanaged destination", function()
		local session, instance, control = structuralSession("Parent")
		local unmanaged = Instance.new("Folder")
		local success, problem = pcall(function()
			instance.Parent = unmanaged
			session:__queueChange(instance, "Parent")
			expect(session.__localPropertyEdits.EDITED.Parent ~= nil).to.equal(true)
			expect(session:flushChanges()).to.equal(nil)
			control.expectValue("PROBE")
			expect(next(session.__localPropertyEdits)).to.equal(nil)
			expect(#control.requests).to.equal(0)
		end)
		control.cleanup()
		unmanaged:Destroy()
		assert(success, problem)
	end)

	it("should preserve newer local properties across delayed server echoes at every write stage", function()
		for _, stage in { "pending", "queued", "inflight", "answered" } do
			local session, part, control = propertySession("Part")
			local function edit(width)
				part.Size = Vector3.new(width, 2, 2)
				session:__queueChange(part, "Size")
			end
			local function echo(width)
				session:__applyPatch({
					added = {},
					removed = {},
					updated = {
						{ id = "EDITED", changedProperties = { Size = { Vector3 = { width, 2, 2 } } } },
					},
				})
			end
			local function answer(index, revision)
				local result = writeResult()
				result.messageCursor = revision
				control.settle[index](result)
			end
			local success, problem = pcall(function()
				edit(4)
				local first = session:flushChanges()
				edit(5)
				local second = if stage ~= "pending" then session:flushChanges() else nil
				if stage == "inflight" or stage == "answered" then
					answer(1, 1)
					first:await()
				end
				if stage == "answered" then
					answer(2, 2)
					second:await()
				end
				echo(4)
				expect(part.Size).to.equal(Vector3.new(5, 2, 2))
				control.cursor = 1
				session:__releaseLocalProperties(control.cursor)
				if stage == "pending" or stage == "queued" then
					answer(1, 1)
					first:await()
				end
				if second == nil then
					second = session:flushChanges()
				end
				expect(control.requests[2].updated[1].changedProperties.Size.Vector3[1]).to.equal(5)
				if stage ~= "answered" then
					answer(2, 2)
					second:await()
				end
				echo(5)
				control.cursor = 2
				session:__releaseLocalProperties(control.cursor)
				expect(part.Size).to.equal(Vector3.new(5, 2, 2))
				echo(6)
				expect(part.Size).to.equal(Vector3.new(6, 2, 2))
			end)
			session:stop()
			part:Destroy()
			assert(success, `{stage} {tostring(problem)}`)
		end
	end)

	it("should retain buffered authoritative values across unrelated structural patches", function()
		local session, part, control = propertySession("Part")
		local unrelated = Instance.new("Folder")
		session.__instanceMap:insert("UNRELATED", unrelated)
		local success, problem = pcall(function()
			part.Size = Vector3.new(5, 2, 2)
			session:__queueChange(part, "Size")
			local write = session:flushChanges()
			for _, width in { 5, 6 } do
				session:__applyPatch({
					added = {},
					removed = {},
					updated = { { id = "EDITED", changedProperties = { Size = { Vector3 = { width, 2, 2 } } } } },
				})
			end
			session:__applyPatch({
				added = {},
				removed = {},
				updated = { { id = "UNRELATED", changedName = "ServerName", changedProperties = {} } },
			})
			expect(unrelated.Name).to.equal("ServerName")
			control.cursor = 3
			local result = writeResult()
			result.messageCursor = 1
			control.settle[1](result)
			write:await()
			expect(part.Size).to.equal(Vector3.new(6, 2, 2))
			expect(next(session.__localPropertyEdits)).to.equal(nil)
		end)
		session:stop()
		part:Destroy()
		unrelated:Destroy()
		assert(success, problem)
	end)

	it("should keep pending local properties protected when another instance is renamed", function()
		local session, part = propertySession("Part")
		local unrelated = Instance.new("Folder")
		session.__instanceMap:insert("UNRELATED", unrelated)
		local success, problem = pcall(function()
			part.Size = Vector3.new(5, 2, 2)
			session:__queueChange(part, "Size")
			session:__applyPatch({
				added = {},
				removed = {},
				updated = {
					{ id = "UNRELATED", changedName = "ServerName", changedProperties = {} },
					{ id = "EDITED", changedProperties = { Size = { Vector3 = { 4, 2, 2 } } } },
				},
			})
			expect(part.Size).to.equal(Vector3.new(5, 2, 2))
		end)
		session:stop()
		part:Destroy()
		unrelated:Destroy()
		assert(success, problem)
	end)

	for _, action in { "renamed", "reclassified", "removed" } do
		it(`should preserve buffered properties on children retained when an ancestor is {action}`, function()
			local session, part = propertySession("Part")
			local root = Instance.new("Folder")
			local parent = Instance.new("Folder")
			parent.Parent = root
			part.Parent = parent
			session.__instanceMap:insert("ROOT", root)
			session.__instanceMap:insert("PARENT", parent)
			session.__instanceMap.knownParents[part] = parent
			local success, problem = pcall(function()
				part.Size = Vector3.new(5, 2, 2)
				session:__queueChange(part, "Size")
				session:__applyPatch({
					added = {},
					removed = {},
					updated = { { id = "EDITED", changedProperties = { Size = { Vector3 = { 6, 2, 2 } } } } },
				})
				local update = { id = "PARENT", changedProperties = {} }
				if action == "renamed" then
					update.changedName = "ServerName"
				elseif action == "reclassified" then
					update.changedClassName = "Model"
				else
					update = { id = "EDITED", changedParent = "ROOT", changedProperties = {} }
				end
				session:__applyPatch({
					added = {},
					removed = if action == "removed" then { "PARENT" } else {},
					updated = { update },
				})
				if action == "renamed" then
					expect(parent.Name).to.equal("ServerName")
				elseif action == "reclassified" then
					expect(part.Parent.ClassName).to.equal("Model")
				else
					expect(part.Parent).to.equal(root)
				end
				expect(session.__instanceMap.fromIds.EDITED).to.equal(part)
				expect(part.Size).to.equal(Vector3.new(6, 2, 2))
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
			session:stop()
			root:Destroy()
			parent:Destroy()
			assert(success, problem)
		end)
	end

	it("should not replay old buffered values onto a recreated authoritative subtree", function()
		local session, part = propertySession("Part")
		local root = Instance.new("Folder")
		local parent = Instance.new("Folder")
		parent.Parent = root
		part.Parent = parent
		session.__instanceMap:insert("ROOT", root)
		session.__instanceMap:insert("PARENT", parent)
		session.__instanceMap.knownParents[part] = parent
		local success, problem = pcall(function()
			part.Size = Vector3.new(5, 2, 2)
			session:__queueChange(part, "Size")
			session:__applyPatch({
				added = {},
				removed = {},
				updated = { { id = "EDITED", changedProperties = { Size = { Vector3 = { 6, 2, 2 } } } } },
			})
			session:__applyPatch({
				added = {
					PARENT = {
						Id = "PARENT",
						Parent = "ROOT",
						Name = "Replacement",
						ClassName = "Model",
						Properties = {},
						Children = { "EDITED" },
					},
					EDITED = {
						Id = "EDITED",
						Parent = "PARENT",
						Name = "ReplacementPart",
						ClassName = "Part",
						Properties = { Size = { Vector3 = { 8, 2, 2 } } },
						Children = {},
					},
				},
				removed = { "PARENT" },
				updated = {},
			})
			local replacement = session.__instanceMap.fromIds.EDITED
			expect(replacement == part).to.equal(false)
			expect(replacement.Size).to.equal(Vector3.new(8, 2, 2))
			expect(next(session.__localPropertyEdits)).to.equal(nil)
		end)
		session:stop()
		root:Destroy()
		parent:Destroy()
		assert(success, problem)
	end)

	it("should protect ordinary model-backed string values across delayed echoes", function()
		local session, value, control = propertySession("StringValue")
		local success, problem = pcall(function()
			value.Value = "first"
			session:__queueChange(value, "Value")
			local first = session:flushChanges()
			value.Value = "second"
			session:__queueChange(value, "Value")
			session:__applyPatch({
				added = {},
				removed = {},
				updated = { { id = "EDITED", changedProperties = { Value = { String = "first" } } } },
			})
			expect(value.Value).to.equal("second")
			local result = writeResult()
			result.messageCursor = 1
			control.settle[1](result)
			first:await()
			local second = session:flushChanges()
			expect(control.requests[2].updated[1].changedProperties.Value.String).to.equal("second")
			result.messageCursor = 2
			control.settle[2](result)
			second:await()
		end)
		session:stop()
		value:Destroy()
		assert(success, problem)
	end)

	it("should not retain local generations for DataModel changes the batcher ignores", function()
		local session, unused, control = propertySession("Folder")
		session.__instanceMap:insert("ROOT", game)
		local success, problem = pcall(function()
			session:__queueChange(game, "Attributes")
			expect(session:flushChanges()).to.equal(nil)
			expect(#control.requests).to.equal(0)
			expect(next(session.__localPropertyEdits)).to.equal(nil)
		end)
		session:stop()
		unused:Destroy()
		assert(success, problem)
	end)

	it("should apply a refused property's restoration regardless of response ordering", function()
		for _, responseFirst in { false, true } do
			local session, part, control = propertySession("Part")
			local success, problem = pcall(function()
				part.Size = Vector3.new(5, 2, 2)
				session:__queueChange(part, "Size")
				local write = session:flushChanges()
				local result = writeResult({ { message = "Property is excluded" } })
				result.messageCursor = 1
				if responseFirst then
					control.settle[1](result)
					write:await()
				end
				session:__applyPatch({
					added = {},
					removed = {},
					updated = {
						{ id = "EDITED", changedProperties = { Size = { Vector3 = { 2, 2, 2 } } } },
					},
				})
				expect(part.Size).to.equal(Vector3.new(5, 2, 2))
				control.cursor = 1
				session:__releaseLocalProperties(control.cursor)
				if not responseFirst then
					control.settle[1](result)
					write:await()
				end
				expect(part.Size).to.equal(Vector3.new(2, 2, 2))
				expect(session:getSyncResults()[1].status).to.equal("Failed")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
			session:stop()
			part:Destroy()
			assert(success, problem)
		end
	end)

	it("should never suppress structural authority", function()
		local session, part = propertySession("Part")
		local success, problem = pcall(function()
			part.Size = Vector3.new(5, 2, 2)
			session:__queueChange(part, "Size")
			session:__applyPatch({
				added = {},
				removed = {},
				updated = {
					{
						id = "EDITED",
						changedName = "ServerName",
						changedProperties = { Size = { Vector3 = { 2, 2, 2 } } },
					},
				},
			})
			expect(part.Size).to.equal(Vector3.new(2, 2, 2))
			expect(part.Name).to.equal("ServerName")
			expect(next(session.__localPropertyEdits)).to.equal(nil)
		end)
		session:stop()
		part:Destroy()
		assert(success, problem)
	end)

	it("should preserve filesystem payload authority regardless of response ordering", function()
		for _, responseFirst in { false, true } do
			local session, value, control = propertySession("StringValue")
			local success, problem = pcall(function()
				value.Value = "Studio text"
				session:__queueChange(value, "Value")
				local write = session:flushChanges()
				local result = writeResult(nil, {
					removed_instances = {},
					added_instances = {},
					updated_instances = { { id = "EDITED" } },
				})
				result.messageCursor = 1
				if responseFirst then
					control.settle[1](result)
					write:await()
				end
				session:__applyPatch({
					added = {},
					removed = {},
					updated = { { id = "EDITED", changedProperties = { Value = { String = "Filesystem text" } } } },
				})
				control.cursor = 1
				session:__releaseLocalProperties(control.cursor)
				if not responseFirst then
					control.settle[1](result)
					write:await()
				end
				expect(value.Value).to.equal("Filesystem text")
				expect(session:getSyncResults()[1].status).to.equal("Conflicted")
				expect(next(session.__localPropertyEdits)).to.equal(nil)
			end)
			session:stop()
			value:Destroy()
			assert(success, problem)
		end
	end)

	it("should discard pending property generations when a session stops", function()
		local session, part = propertySession("Part")
		part.Size = Vector3.new(5, 2, 2)
		session:__queueChange(part, "Size")
		expect(next(session.__localPropertyEdits) ~= nil).to.equal(true)
		session:stop()
		expect(session.__localPropertyEdits).to.equal(nil)
		part:Destroy()
	end)

	it("should retain the first local change cursor until the batch is flushed", function()
		local cursor = 0
		local batcher = {
			__pendingPropertyChanges = {},
			isEmpty = function(self)
				return next(self.__pendingPropertyChanges) == nil
			end,
			add = function(self, instance, propertyName)
				self.__pendingPropertyChanges[instance] = propertyName
			end,
		}
		local session = sessionState({
			__apiContext = {
				getMessageCursor = function()
					return cursor
				end,
			},
			__changeBatcher = batcher,
		}, ServeSession)
		session:__queueChange("Part", "Transparency")
		cursor = 5
		session:__queueChange("Part", "CanCollide")
		expect(session.__pendingWriteCursor).to.equal(0)
		table.clear(batcher.__pendingPropertyChanges)
		session:__queueChange("Part", "Transparency")
		expect(session.__pendingWriteCursor).to.equal(5)
	end)

	it("should classify saved writes", function()
		expect(ServeSession.getWriteStatus(writeResult())).to.equal("Saved")
	end)

	it("should classify every conflict shape", function()
		for _, key in { "removed_instances", "added_instances", "updated_instances" } do
			local result = writeResult()
			table.insert(result.conflicts[key], {})
			expect(ServeSession.getWriteStatus(result)).to.equal("Conflicted")
		end
	end)

	it("should classify errors as failed even with conflicts", function()
		local result = writeResult({ { message = "Write failed" } })
		table.insert(result.conflicts.added_instances, {})
		expect(ServeSession.getWriteStatus(result)).to.equal("Failed")
	end)

	-- The setting is read for each write, so a change mid-session applies to
	-- the next write and is recorded with it.
	it("should send and record the authority set when each write starts", function()
		local Settings = require(script.Parent.Settings)
		local original = Settings:get("twoWaySyncAuthority")
		local success, err = pcall(function()
			local sent = {}
			local session = sessionState({
				__apiContext = {
					write = function(_self, _patch, _cursor, authority)
						table.insert(sent, authority)
						return Promise.resolve(writeResult())
					end,
				},
				__syncResults = {},
			}, ServeSession)
			for _, authority in { "Studio", "Filesystem", "Studio" } do
				Settings:set("twoWaySyncAuthority", authority)
				session:__writePatch({ updated = {}, added = {}, removed = {} }):await()
			end
			expect(table.concat(sent, ",")).to.equal("Studio,Filesystem,Studio")
			local results = session:getSyncResults()
			expect(results[1].authority).to.equal("Studio")
			expect(results[2].authority).to.equal("Filesystem")
		end)
		Settings:set("twoWaySyncAuthority", original)
		assert(success, err)
	end)

	-- A live edit session pins the authority, so a Studio edit still loses to
	-- the filesystem even when the user's setting says otherwise.
	it("should send and record a pinned authority instead of the setting", function()
		local Settings = require(script.Parent.Settings)
		local original = Settings:get("twoWaySyncAuthority")
		local success, err = pcall(function()
			Settings:set("twoWaySyncAuthority", "Studio")
			local sent = {}
			local session = sessionState({
				__twoWaySyncAuthority = "Filesystem",
				__apiContext = {
					write = function(_self, _patch, _cursor, authority)
						table.insert(sent, authority)
						return Promise.resolve(writeResult())
					end,
				},
				__syncResults = {},
			}, ServeSession)
			Settings:set("twoWaySyncAuthority", "Studio")
			session:__writePatch({ updated = {}, added = {}, removed = {} }):await()
			Settings:set("twoWaySyncAuthority", "Filesystem")
			session:__writePatch({ updated = {}, added = {}, removed = {} }):await()
			expect(table.concat(sent, ",")).to.equal("Filesystem,Filesystem")
			local results = session:getSyncResults()
			expect(results[1].authority).to.equal("Filesystem")
			expect(results[2].authority).to.equal("Filesystem")
		end)
		Settings:set("twoWaySyncAuthority", original)
		assert(success, err)
	end)

	-- A session that records what reaches the change batcher.
	local function changeSession(twoWaySync, deferring)
		local queued = {}
		local session = sessionState({
			__twoWaySync = twoWaySync,
			__deferredChanges = if deferring then {} else nil,
			__changeBatcher = {
				__pendingPropertyChanges = {},
				isEmpty = function()
					return #queued == 0
				end,
				add = function(_self, instance, propertyName)
					table.insert(queued, instance.Name .. "." .. propertyName)
				end,
				addChild = function(_self, instance)
					table.insert(queued, instance.Name .. ".Added")
				end,
			},
			__apiContext = {
				getMessageCursor = function()
					return 1
				end,
			},
		}, ServeSession)
		return session, queued
	end

	-- New instances follow the same rules as edits, and keep their order
	-- among them when held during the initial sync.
	it("should drop, hold, or queue a Studio-created instance in order", function()
		local created = Instance.new("Folder")
		created.Name = "Created"
		local edited = Instance.new("Folder")
		edited.Name = "Edited"
		for _, twoWaySync in { false, true } do
			for _, deferring in { false, true } do
				local session, queued = changeSession(twoWaySync, deferring)
				session:__onInstanceChanged(edited, "Name")
				session:__onChildAdded(created)
				if deferring then
					expect(#queued).to.equal(0)
					session:__releaseDeferredChanges()
				end
				local expected = if twoWaySync then "Edited.Name,Created.Added" else ""
				expect(table.concat(queued, ",")).to.equal(expected)
			end
		end
		created:Destroy()
		edited:Destroy()
	end)

	-- An edit made while connecting must survive the initial catch-up and be sent
	-- ahead of edits made later, while the rest of the catch-up still applies.
	it("should hold edits made while connecting and keep them out of the catch-up", function()
		local root = Instance.new("Folder")
		local edited = Instance.new("Part")
		edited.Name = "Edited"
		edited.Parent = root
		local other = Instance.new("Part")
		other.Name = "Other"
		other.Parent = root
		local unmanaged = Instance.new("Part")
		local pasted = Instance.new("Folder")
		pasted.Name = "Pasted"
		pasted.Parent = root
		local session = sessionState({
			__deferredChanges = { { instance = other, propertyName = "Name" } },
			__instanceMap = { fromInstances = { [root] = "ROOT", [edited] = "EDITED", [other] = "OTHER" } },
		}, ServeSession)
		local catchUp = {
			updated = {
				{ id = "EDITED", changedName = "Server", changedProperties = { CFrame = "server" } },
				{
					id = "OTHER",
					changedName = "Server",
					changedProperties = { CFrame = "server", Anchored = "server" },
				},
			},
		}
		session:__keepConnectingEdits(catchUp, {
			{ child = pasted },
			{ instance = edited, propertyName = "Name" },
			{ instance = other, propertyName = "Name" },
			{ instance = edited, propertyName = "CFrame" },
			{ instance = other, propertyName = "Anchored" },
			{ instance = edited, propertyName = "Source" },
			{ instance = unmanaged, propertyName = "CFrame" },
		})

		expect(#catchUp.updated).to.equal(1)
		expect(catchUp.updated[1].id).to.equal("OTHER")
		expect(catchUp.updated[1].changedProperties.CFrame).to.equal("server")
		expect(catchUp.updated[1].changedProperties.Anchored).to.equal(nil)
		-- Already held, but still protected from the catch-up.
		expect(catchUp.updated[1].changedName).to.equal(nil)
		local held = {}
		for _, change in session.__deferredChanges do
			local target = change.child or change.instance
			table.insert(held, target.Name .. "." .. (change.propertyName or "Added"))
		end
		expect(table.concat(held, ",")).to.equal("Pasted.Added,Edited.Name,Edited.CFrame,Other.Anchored,Other.Name")
		root:Destroy()
		unmanaged:Destroy()
	end)

	-- A rejected addition stops being tracked, root and all, and only the
	-- additions the server rejected are affected. A failed write rejects all.
	it("should stop tracking only the additions the server rejected", function()
		local InstanceMap = require(script.Parent.InstanceMap)
		local PatchSet = require(script.Parent.PatchSet)
		for _, outcome in { "rejectFirst", "rejectChild", "transportFailure", "propertyError", "accepted" } do
			local instanceMap = InstanceMap.new()
			for _, id in { "A", "A_CHILD", "B" } do
				instanceMap:insert(id, Instance.new("Folder"))
			end
			local session = sessionState({ __instanceMap = instanceMap }, ServeSession)
			local patch = PatchSet.newEmpty()
			patch.added = {
				A = { ids = { id = "A", children = { { id = "A_CHILD", children = {} } } } },
				B = { ids = { id = "B", children = {} } },
			}
			local result = if outcome == "transportFailure"
				then nil
				else {
					errors = if outcome == "rejectFirst"
						then { { id = "A" } }
						elseif outcome == "rejectChild" then { { id = "A_CHILD" } }
						elseif outcome == "propertyError" then { { id = "A", property = "Value" } }
						else {},
				}
			session:__untrackRejectedAdditions(patch, result)

			local expectedGone = ({
				rejectFirst = { A = true, A_CHILD = true },
				rejectChild = { A_CHILD = true },
				transportFailure = { A = true, A_CHILD = true, B = true },
				propertyError = {},
				accepted = {},
			})[outcome]
			for _, id in { "A", "A_CHILD", "B" } do
				expect(instanceMap.fromIds[id] == nil).to.equal(expectedGone[id] == true)
			end
			instanceMap:stop()
		end
	end)

	-- A deletion the server saved stops tracking the instance and everything
	-- under it, so an undo sends it back as created. Others stay tracked.
	-- An undo that came back before the response is created again. Walks
	-- every combination of the deletion being saved and already undone.
	it("should stop tracking only the deletions the server saved", function()
		local InstanceMap = require(script.Parent.InstanceMap)
		for _, saved in { false, true } do
			for _, undone in { false, true } do
				local instanceMap = InstanceMap.new()
				local deleted = Instance.new("Folder")
				local child = Instance.new("Folder")
				child.Parent = deleted
				local kept = Instance.new("Folder")
				instanceMap:insert("DELETED", deleted)
				instanceMap:insert("CHILD", child)
				instanceMap:insert("KEPT", kept)
				if undone then
					deleted.Parent = kept
				end
				local queued = {}
				local session = sessionState({
					__instanceMap = instanceMap,
					__markBatchStart = function() end,
					__changeBatcher = {
						addChild = function(_self, instance)
							table.insert(queued, instance)
						end,
					},
				}, ServeSession)

				session:__untrackSavedRemovals({
					accepted = {
						removed_instances = if saved then { "DELETED" } else {},
						added_instances = {},
						updated_instances = {},
					},
				})

				expect(instanceMap.fromIds.DELETED == nil).to.equal(saved)
				expect(instanceMap.fromInstances[child] == nil).to.equal(saved)
				expect(instanceMap.fromIds.KEPT).to.equal(kept)
				expect(#queued).to.equal(if saved and undone then 1 else 0)
				instanceMap:stop()
				deleted:Destroy()
				kept:Destroy()
			end
		end
	end)

	-- Every combination of two-way sync and the initial sync still running.
	-- An edit is dropped without two-way sync, held while the place is only
	-- partly known, and queued otherwise.
	it("should drop, hold, or queue a Studio edit", function()
		local instance = Instance.new("Folder")
		instance.Name = "Edited"
		for _, twoWaySync in { false, true } do
			for _, deferring in { false, true } do
				local session, queued = changeSession(twoWaySync, deferring)
				session:__onInstanceChanged(instance, "Name")

				local held = if session.__deferredChanges then #session.__deferredChanges else 0
				expect(#queued).to.equal(if twoWaySync and not deferring then 1 else 0)
				expect(held).to.equal(if twoWaySync and deferring then 1 else 0)
			end
		end
		instance:Destroy()
	end)

	it("should release held edits in order and queue later ones directly", function()
		local first = Instance.new("Folder")
		first.Name = "First"
		local second = Instance.new("Folder")
		second.Name = "Second"
		local session, queued = changeSession(true, true)

		session:__onInstanceChanged(first, "Parent")
		session:__onInstanceChanged(second, "Name")
		session:__onInstanceChanged(first, "Name")
		expect(#queued).to.equal(0)

		session:__releaseDeferredChanges()
		expect(table.concat(queued, ",")).to.equal("First.Parent,Second.Name,First.Name")
		expect(session.__deferredChanges).to.equal(nil)

		session:__onInstanceChanged(second, "Parent")
		expect(queued[4]).to.equal("Second.Parent")

		-- Releasing again must not replay anything.
		session:__releaseDeferredChanges()
		expect(#queued).to.equal(4)
		first:Destroy()
		second:Destroy()
	end)

	-- A stopped session must unwind before another unit of work, whether or
	-- not its next budget call would yield.
	it("should cancel a stopped sync before its next budget step", function()
		for _, yielded in { false, true } do
			for _, status in { "Connecting", "Connected", "Disconnected" } do
				local session = sessionState({ __status = status }, ServeSession)
				local step = session:__syncStep(function()
					return yielded
				end)
				local ok, err = pcall(step)
				local shouldCancel = status == "Disconnected"
				expect(ok).to.equal(not shouldCancel)
				if shouldCancel then
					expect(err).to.equal(ServeSession.SYNC_CANCELLED)
				end
			end
		end
	end)

	-- Stopping the session while hydration is suspended must end the sync
	-- there: no diff, no confirmation, no patch, and no held edits sent.
	it("should abandon the initial sync when the session stops mid-walk", function()
		local reached = {}
		local queued = {}
		local session
		session = sessionState({
			__status = "Connecting",
			__twoWaySync = true,
			__deferredChanges = { { instance = Instance.new("Folder"), propertyName = "Name" } },
			__updateLoadingText = function() end,
			__syncStep = function(self)
				-- Stands in for a budget that yields on the first step.
				return ServeSession.__syncStep(self, function()
					return true
				end)
			end,
			__userConfirmCallback = function()
				table.insert(reached, "confirm")
				return "Accept"
			end,
			__changeBatcher = {
				__pendingPropertyChanges = {},
				add = function()
					table.insert(queued, "edit")
				end,
			},
			__reconciler = {
				hydrate = function(_self, _instances, _rootId, _root, step)
					table.insert(reached, "hydrate")
					session.__status = "Disconnected"
					step()
					table.insert(reached, "hydrate finished")
				end,
				diff = function()
					table.insert(reached, "diff")
					return true, { removed = {}, added = {}, updated = {} }
				end,
			},
			__apiContext = {
				read = function()
					return Promise.resolve({ messageCursor = 1, instances = {} })
				end,
				setMessageCursor = function() end,
				getMessageCursor = function()
					return 1
				end,
			},
		}, ServeSession)

		local ok, err = session:__initialSync({ rootInstanceId = "ROOT" }):await()
		expect(ok).to.equal(false)
		expect(string.find(tostring(err), ServeSession.SYNC_CANCELLED, 1, true) ~= nil).to.equal(true)
		expect(table.concat(reached, ",")).to.equal("hydrate")
		expect(#queued).to.equal(0)
		session.__deferredChanges[1].instance:Destroy()
	end)
end
