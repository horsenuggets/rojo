--[[
	Runs against a disposable place created by scripts/sync-latency.py. All timing
	intervals begin inside Studio, so MCP and launcher overhead are excluded.
]]

const ChangeHistoryService = game:GetService("ChangeHistoryService")
const EncodingService = game:GetService("EncodingService")
const HttpService = game:GetService("HttpService")
const ReplicatedStorage = game:GetService("ReplicatedStorage")
const ScriptEditorService = game:GetService("ScriptEditorService")
const SerializationService = game:GetService("SerializationService")
const BRIDGE = "__BRIDGE_URL__"
const TOKEN = "__TOKEN__"
const TIMEOUT = 20
const POLL = 0.01
const WAIT_BATCH_SIZE = 1000

const function request(route, body)
	const response = HttpService:RequestAsync({
		Url = `{BRIDGE}/{route}`,
		Method = if body then "POST" else "GET",
		Headers = { ["Content-Type"] = "application/json" },
		Body = if body then HttpService:JSONEncode(body) else nil,
	})
	assert(response.Success, response.Body)
	return HttpService:JSONDecode(response.Body)
end

const function waitFor(predicate)
	const deadline = os.clock() + TIMEOUT
	repeat
		const matched = predicate()
		if os.clock() >= deadline then
			break
		end
		if matched then
			return
		end
		task.wait(POLL)
	until os.clock() >= deadline
	error("The destination did not converge before the deadline.")
end

const function disk(path, options)
	const body = options or {}
	body.path = path
	body.timeout = TIMEOUT
	const result = request("wait", body)
	assert(result.success, result.error)
end

const function diskChecks(checks)
	for first = 1, #checks, WAIT_BATCH_SIZE do
		const batch = table.move(checks, first, math.min(first + WAIT_BATCH_SIZE - 1, #checks), 1, {})
		const result = request("wait", { checks = batch, timeout = TIMEOUT })
		assert(result.success, result.error)
	end
end

const function fs(operation, path, content, destination)
	return request("fs", { operation = operation, path = path, content = content, destination = destination })
end

const function model(className, properties, attributes)
	return HttpService:JSONEncode({ className = className, properties = properties, attributes = attributes })
end

const function encodedModel(instance)
	return buffer.tostring(EncodingService:Base64Encode(SerializationService:SerializeInstancesAsync({ instance })))
end

const function nativeDisk(path, predicate)
	waitFor(function()
		const response = request("read", { path = path })
		if not response.exists then
			return false
		end
		const content = EncodingService:Base64Decode(buffer.fromstring(response.contentBase64))
		const instances = SerializationService:DeserializeInstancesAsync(content)
		const matched = predicate(instances[1])
		for _, instance in instances do
			instance:Destroy()
		end
		return matched
	end)
end

const function sameScriptChildren(original, copy)
	if not copy then
		return false
	end
	const originals = original:GetChildren()
	const children = copy:GetChildren()
	if #children ~= #originals then
		return false
	end
	const expected = {}
	for _, child in originals do
		expected[child.Name] = child
	end
	for _, child in children do
		const source = expected[child.Name]
		if
			not source
			or child.ClassName ~= source.ClassName
			or child.Source ~= source.Source
			or ScriptEditorService:GetEditorSource(child) ~= ScriptEditorService:GetEditorSource(source)
		then
			return false
		end
		expected[child.Name] = nil
	end
	return true
end

local mounted
local api
local settings
local savedSettings
const function main()
	assert(ReplicatedStorage:WaitForChild("SyncLatencyToken", 10).Value == TOKEN, "Wrong benchmark place.")
	assert(game:GetService("RunService"):IsEdit(), "The benchmark requires edit mode.")
	const config = request("config")
	assert(config.token == TOKEN, "Wrong benchmark bridge.")
	const Rojo = ReplicatedStorage:WaitForChild("Rojo")
	const Roact = require(Rojo.Packages.Roact)
	const Promise = require(Rojo.Packages.Promise)
	settings = require(Rojo.Plugin.Settings)
	savedSettings = table.clone(settings._values)
	-- The embedded modules have no Plugin ancestor, so these values are memory-only.
	settings._values.autoReconnect = false
	settings._values.checkForUpdates = false
	settings._values.confirmationBehavior = "Never"
	settings._values.logLevel = "Info"
	settings._values.playSounds = false
	settings._values.syncReminderMode = "None"
	settings._values.syncReminderPolling = false
	settings._values.timingLogsEnabled = config.diagnostics == true
	settings._values.twoWaySync = true
	settings._values.twoWaySyncAuthority = "Studio"
	if config.scenario == "unit-tests" then
		const boundaryChecks = {}
		for index = 1, 10001 do
			boundaryChecks[index] = { path = "Left/Source.luau", content = "return 0\n" }
		end
		diskChecks(boundaryChecks)
		boundaryChecks[#boundaryChecks] = { path = "../outside" }
		assert(not pcall(diskChecks, boundaryChecks), "A failed trailing batch must not be skipped.")
		const original = Instance.new("Folder")
		const source = Instance.new("ModuleScript")
		source.Name = "Expected"
		source.Source = "return 1\n"
		source.Parent = original
		const copy = original:Clone()
		assert(not sameScriptChildren(original, nil), "A missing copy must not converge.")
		assert(sameScriptChildren(original, copy), "Matching scripts must converge.")
		copy.Expected.Source = ""
		assert(not sameScriptChildren(original, copy), "Pending Source must not converge.")
		copy.Expected.Source = source.Source
		copy.Expected.Name = "Wrong"
		assert(not sameScriptChildren(original, copy), "Wrong names must not converge.")
		copy.Wrong:Destroy()
		const wrongClass = Instance.new("Folder")
		wrongClass.Name = "Expected"
		wrongClass.Parent = copy
		assert(not sameScriptChildren(original, copy), "Wrong classes must not converge.")
		wrongClass:Destroy()
		assert(not sameScriptChildren(original, copy), "Missing children must not converge.")
		source:Clone().Parent = copy
		source:Clone().Parent = copy
		assert(not sameScriptChildren(original, copy), "Extra children must not converge.")
		copy:Destroy()
		original:Destroy()
		settings._values.typecheckingEnabled = true
		const TestEZ = require(Rojo.Packages.TestEZ)
		const started = os.clock()
		const result =
			TestEZ.TestBootstrap:run({ Rojo.Plugin, Rojo.Packages.Http, Rojo.Packages.Log, Rojo.Packages.RbxDom })
		const failures = {}
		result:visitAllNodes(function(node)
			if #node.errors > 0 then
				table.insert(failures, { name = node.planNode.phrase, errors = node.errors })
			end
		end)
		request("result", {
			case = "plugin-tests",
			direction = "verification",
			success = result.failureCount == 0,
			elapsedMs = (os.clock() - started) * 1000,
			passed = result.successCount,
			failed = result.failureCount,
			failures = failures,
		})
		assert(result.failureCount == 0, "Plugin unit tests failed.")
		return
	end
	const App = require(Rojo.Plugin.App)
	const SharedAPI = require(Rojo.Plugin.SharedAPI)
	const claimGlobals = SharedAPI.claimGlobals
	const privateGlobals: { [string]: any } = {}
	SharedAPI.claimGlobals = function(_globals, embeddedApi)
		api = embeddedApi
		claimGlobals(privateGlobals, embeddedApi)
	end
	local registeredApp
	const register = SharedAPI.register
	SharedAPI.register = function(app)
		registeredApp = app
		return register(app)
	end
	mounted = Roact.mount(Roact.createElement(App, { plugin = plugin }), game:GetService("CoreGui"), "SyncLatencyLab")
	SharedAPI.register = register
	SharedAPI.claimGlobals = claimGlobals
	assert(api and privateGlobals.RojoPlus == api, "The embedded plugin did not register its private API.")
	assert(api.getTwoWaySyncAuthority().authority == "Studio", "The benchmark captured a different plugin build.")

	local sequence = 0
	local incoming
	const function measure(name, direction, action, verify, allowFailure)
		sequence += 1
		incoming = if config.diagnostics then { count = 0, samples = {}, sampleLimit = 3 } else nil
		api.clearSyncResults()
		const startedUnixMs = DateTime.now().UnixTimestampMillis
		const start = os.clock()
		const ok, err = xpcall(action, debug.traceback)
		const elapsed = (os.clock() - start) * 1000
		const finishedUnixMs = DateTime.now().UnixTimestampMillis
		local stable, stableError = true, nil
		if ok then
			-- Keep echoes out of the following sample, and detect immediate reversions.
			task.wait(0.3)
			stable, stableError = pcall(function()
				const session = registeredApp.serveSession
				if session then
					waitFor(function()
						return (
							session.__lastPublication == nil
							or session.__lastPublication:getStatus() ~= Promise.Status.Started
						)
							and (
								session.__lastWrite == nil
								or session.__lastWrite:getStatus() ~= Promise.Status.Started
							)
					end)
				end
				if verify then
					verify()
				end
			end)
		end
		const settledMs = (os.clock() - start) * 1000
		request("result", {
			case = name,
			direction = direction,
			elapsedMs = elapsed,
			settledMs = settledMs,
			startedUnixMs = startedUnixMs,
			finishedUnixMs = finishedUnixMs,
			success = ok and stable,
			error = if not ok then tostring(err) elseif not stable then tostring(stableError) else nil,
			sequence = sequence,
			size = config.size,
			stages = if ok and type(err) == "table" then err else nil,
			outcomes = api.getSyncResults(),
			incoming = incoming,
		})
		assert(
			(ok and stable) or allowFailure,
			`Benchmark action "{direction}/{name}" failed. Later dependent samples were not run.`
		)
		return ok and stable
	end

	measure("connect", "connection", function()
		const result = api.connectAndAccept("127.0.0.1", tostring(config.rojoPort), 60)
		assert(result.success, result.error)
	end)
	const root = ReplicatedStorage:WaitForChild("SyncLatencyLab", 20)
	const left = root:WaitForChild("Left", 20)
	const right = root:WaitForChild("Right", 20)
	const source = left:WaitForChild("Source", 20)
	const part = left:WaitForChild("Part", 20)
	const value = left:WaitForChild("Value", 20)
	const move = left:WaitForChild("Move", 20)
	if config.diagnostics then
		registeredApp.serveSession:hookPrecommit(function(patch)
			if incoming then
				incoming.count += 1
				if #incoming.samples < incoming.sampleLimit then
					table.insert(
						incoming.samples,
						{ added = patch.added, removed = patch.removed, updated = patch.updated }
					)
				end
			end
		end)
	end
	local number = 1000
	const function nextSource()
		number += 1
		return `return {number}\n`
	end
	const function sameSource(text)
		return source.Source == text and ScriptEditorService:GetEditorSource(source) == text
	end

	if config.scenario == "deletion" then
		for sample = 1, config.samples do
			const name = `DiskCopy{sample}`
			measure("duplicate-subtree", "filesystem-to-studio", function()
				const started = os.clock()
				fs("copy", "Left/Move", nil, `Right/{name}`)
				const copied = os.clock()
				waitFor(function()
					return sameScriptChildren(move, right:FindFirstChild(name))
				end)
				return { filesystemMs = (copied - started) * 1000, studioMs = (os.clock() - copied) * 1000 }
			end)
			measure("delete-subtree", "filesystem-to-studio", function()
				fs("remove", `Right/{name}`)
				waitFor(function()
					return right:FindFirstChild(name) == nil
				end)
			end)
		end
		return
	end

	for sample = 1, config.samples do
		measure("bridge-round-trip", "control", function()
			request("config")
		end)
		local text = nextSource()
		measure("closed-source", "filesystem-to-studio", function()
			fs("write", "Left/Source.luau", text)
			waitFor(function()
				return sameSource(text)
			end)
		end, function()
			assert(sameSource(text), "Source reverted.")
		end)
		text = nextSource()
		measure("closed-source", "studio-to-filesystem", function()
			source.Source = text
			disk("Left/Source.luau", { content = text })
		end, function()
			assert(sameSource(text), "Source reverted.")
		end)

		const opened, openError = ScriptEditorService:OpenScriptDocumentAsync(source)
		assert(opened, openError)
		const document = ScriptEditorService:FindScriptDocument(source)
		assert(document, "The open script has no document.")
		text = nextSource()
		measure("open-source", "filesystem-to-studio", function()
			fs("write", "Left/Source.luau", text)
			waitFor(function()
				return document:GetText() == text
			end)
		end, function()
			assert(document:GetText() == text, "Editor Source reverted.")
		end)
		text = nextSource()
		measure("open-source", "studio-to-filesystem", function()
			const lines = document:GetLineCount()
			const accepted, editError = document:EditTextAsync(text, 1, 1, lines, #document:GetLine(lines) + 1)
			assert(accepted, editError)
			disk("Left/Source.luau", { content = text })
		end, function()
			assert(document:GetText() == text, "Editor Source reverted.")
		end)
		const closed, closeError = document:CloseAsync()
		assert(closed, closeError)

		const beforeDiskValue = value.Value
		const marker = `value_{sample}`
		measure("value", "filesystem-to-studio", function()
			fs("write", "Left/Value.model.json", model("StringValue", { Value = marker }))
			waitFor(function()
				return value.Value == marker
			end)
		end)
		measure("undo-filesystem-value", "studio-to-filesystem", function()
			const canUndo, action = ChangeHistoryService:GetCanUndo()
			const prefix = registeredApp.serveSession.PATCH_RECORDING_PREFIX
			assert(
				canUndo and string.sub(action, 1, #prefix) == prefix,
				`Unexpected filesystem undo action "{tostring(action)}".`
			)
			ChangeHistoryService:Undo()
			assert(value.Value == beforeDiskValue, "Undo did not restore the filesystem value.")
			disk("Left/Value.model.json", { contains = beforeDiskValue })
		end)
		measure("redo-filesystem-value", "studio-to-filesystem", function()
			assert(ChangeHistoryService:GetCanRedo(), "The filesystem patch lost redo after its synced undo.")
			ChangeHistoryService:Redo()
			assert(value.Value == marker, "Redo did not restore the filesystem value.")
			disk("Left/Value.model.json", { contains = marker })
		end)
		const studioMarker = `studio_{sample}`
		measure("value", "studio-to-filesystem", function()
			value.Value = studioMarker
			disk("Left/Value.model.json", { contains = studioMarker })
		end)
		measure("property", "filesystem-to-studio", function()
			fs("write", "Left/Part.model.json", model("Part", { Anchored = true, Transparency = 0.25 }))
			waitFor(function()
				return part.Transparency == 0.25
			end)
		end)
		measure("property", "studio-to-filesystem", function()
			part.Transparency = 0.75
			disk("Left/Part.model.json", { contains = "0.75" })
		end)
		const attribute = `attribute_{sample}`
		measure("attribute", "studio-to-filesystem", function()
			part:SetAttribute("Probe", attribute)
			disk("Left/Part.model.json", { contains = attribute })
		end)

		measure("attribute", "filesystem-to-studio", function()
			fs(
				"write",
				"Left/Part.model.json",
				model("Part", { Anchored = true, Transparency = 0.75 }, {
					Probe = `disk_attribute_{sample}`,
				})
			)
			waitFor(function()
				return part:GetAttribute("Probe") == `disk_attribute_{sample}`
			end)
		end)

		const created = `Created{sample}`
		measure("create-script", "filesystem-to-studio", function()
			fs("write", `Left/{created}.luau`, "return 42\n")
			waitFor(function()
				const item = left:FindFirstChild(created)
				return item ~= nil and item.Source == "return 42\n"
			end)
		end)
		measure("delete-script", "filesystem-to-studio", function()
			fs("remove", `Left/{created}.luau`)
			waitFor(function()
				return left:FindFirstChild(created) == nil
			end)
		end)
		const newSource = Instance.new("ModuleScript")
		newSource.Name = created
		newSource.Source = "return 43\n"
		measure("create-script", "studio-to-filesystem", function()
			newSource.Parent = left
			disk(`Left/{created}.luau`, { content = "return 43\n" })
		end)
		measure("rename-script", "studio-to-filesystem", function()
			newSource.Name = `{created}Renamed`
			disk(`Left/{created}Renamed.luau`, { content = "return 43\n" })
			disk(`Left/{created}.luau`, { exists = false })
		end, function()
			assert(left:FindFirstChild(`{created}Renamed`) == newSource, "Rename changed identity.")
		end)
		measure("reparent-script", "studio-to-filesystem", function()
			newSource.Parent = right
			disk(`Right/{created}Renamed.luau`, { content = "return 43\n" })
			disk(`Left/{created}Renamed.luau`, { exists = false })
		end)
		measure("rename-script", "filesystem-to-studio", function()
			fs("rename-script", `Right/{created}Renamed.luau`, nil, `Right/{created}Disk.luau`)
			waitFor(function()
				return newSource.Name == `{created}Disk`
			end)
		end, function()
			assert(right:FindFirstChild(`{created}Disk`) == newSource, "Rename changed identity.")
		end)
		measure("reparent-script", "filesystem-to-studio", function()
			fs("rename-script", `Right/{created}Disk.luau`, nil, `Left/{created}Disk.luau`)
			waitFor(function()
				return newSource.Parent == left
			end)
		end)
		measure("delete-script", "studio-to-filesystem", function()
			newSource.Parent = nil
			disk(`Left/{created}Disk.luau`, { exists = false })
		end)

		const movedName = `Moved{sample}`
		measure("rename-subtree", "studio-to-filesystem", function()
			move.Name = movedName
			disk(`Left/{movedName}/Item00001.luau`)
			disk("Left/Move", { exists = false })
		end)
		measure("reparent-subtree", "studio-to-filesystem", function()
			move.Parent = right
			disk(`Right/{movedName}/Item00001.luau`)
			disk(`Left/{movedName}`, { exists = false })
		end)
		measure("rename-subtree", "filesystem-to-studio", function()
			fs("rename", `Right/{movedName}`, nil, "Right/Move")
			waitFor(function()
				return move.Name == "Move"
			end)
		end)
		measure("reparent-subtree", "filesystem-to-studio", function()
			fs("rename", "Right/Move", nil, "Left/Move")
			waitFor(function()
				return move.Parent == left
			end)
		end, function()
			assert(left.Move == move and #move:GetChildren() == config.size, "Subtree identity or size changed.")
		end)
		measure("temporary-detach", "studio-to-filesystem", function()
			move.Parent = nil
			task.wait(0.5)
			move.Parent = right
			disk("Right/Move/Item00001.luau")
			disk("Left/Move", { exists = false })
		end, function()
			assert(right.Move == move, "Temporary detachment changed identity.")
		end)
		-- Restore outside the measured interval, but wait for it before more actions.
		move.Parent = left
		disk("Left/Move/Item00001.luau")
		disk("Right/Move", { exists = false })
		task.wait(0.3)

		const diskCopy = `DiskCopy{sample}`
		measure("duplicate-subtree", "filesystem-to-studio", function()
			fs("copy", "Left/Move", nil, `Right/{diskCopy}`)
			waitFor(function()
				return sameScriptChildren(move, right:FindFirstChild(diskCopy))
			end)
		end)
		measure("delete-subtree", "filesystem-to-studio", function()
			fs("remove", `Right/{diskCopy}`)
			waitFor(function()
				return right:FindFirstChild(diskCopy) == nil
			end)
		end)
		const promotedName = `Promoted{sample}`
		fs("write", `Left/{promotedName}.luau`, "return 7\n")
		waitFor(function()
			return left:FindFirstChild(promotedName) ~= nil
		end)
		task.wait(0.3)
		const promoted = left[promotedName]
		const child = Instance.new("ModuleScript")
		child.Name = "Child"
		child.Source = "return 8\n"
		measure("script-directory-promotion", "studio-to-filesystem", function()
			child.Parent = promoted
			disk(`Left/{promotedName}/init.luau`, { content = "return 7\n" })
			disk(`Left/{promotedName}/Child.luau`, { content = "return 8\n" })
			disk(`Left/{promotedName}.luau`, { exists = false })
		end, function()
			assert(left[promotedName] == promoted and promoted.Child == child, "Promotion changed identity.")
		end)
		fs("remove", `Left/{promotedName}`)
		waitFor(function()
			return promoted.Parent == nil
		end)
		const contextName = `Context{sample}`
		fs("write", `Left/{contextName}.server.luau`, "print(7)\n")
		waitFor(function()
			return left:FindFirstChild(contextName) ~= nil
		end)
		task.wait(0.3)
		const contextScript = left[contextName]
		measure("run-context", "studio-to-filesystem", function()
			contextScript.RunContext = Enum.RunContext.Client
			disk(`Left/{contextName}.client.luau`, { content = "print(7)\n" })
			disk(`Left/{contextName}.server.luau`, { exists = false })
		end)
		measure("run-context", "filesystem-to-studio", function()
			fs("rename-script", `Left/{contextName}.client.luau`, nil, `Left/{contextName}.server.luau`)
			waitFor(function()
				const current = left:FindFirstChild(contextName)
				return current ~= nil and current:IsA("Script") and current.RunContext == Enum.RunContext.Server
			end)
		end)
		fs("remove", `Left/{contextName}.server.luau`)
		waitFor(function()
			return left:FindFirstChild(contextName) == nil
		end)

		const duplicated = `Duplicate{sample}`
		local copy
		measure("duplicate-subtree", "studio-to-filesystem", function()
			copy = move:Clone()
			copy.Name = duplicated
			const checks = {}
			for _, copiedScript in copy:GetChildren() do
				table.insert(checks, {
					path = `Right/{duplicated}/{copiedScript.Name}.luau`,
					content = copiedScript.Source,
				})
			end
			copy.Parent = right
			diskChecks(checks)
		end)
		if copy then
			measure("delete-subtree", "studio-to-filesystem", function()
				copy.Parent = nil
				disk(`Right/{duplicated}`, { exists = false })
			end)
		end
		const burst = math.min(config.size, 100)
		measure("source-burst", "studio-to-filesystem", function()
			for index = 1, burst do
				move[`Item{string.format("%05d", index)}`].Source = `return {sample * 10000 + index}\n`
			end
			const checks = {}
			for index = 1, burst do
				table.insert(checks, {
					path = `Left/Move/Item{string.format("%05d", index)}.luau`,
					content = `return {sample * 10000 + index}\n`,
				})
			end
			diskChecks(checks)
		end)
		const nativeName = `Native{sample}`
		const prototype = Instance.new("Model")
		prototype.Name = nativeName
		const targetA = Instance.new("Part")
		targetA.Name = "TargetA"
		targetA.Anchored = true
		targetA.Parent = prototype
		const targetB = targetA:Clone()
		targetB.Name = "TargetB"
		targetB.Parent = prototype
		const pointer = Instance.new("ObjectValue")
		pointer.Name = "Pointer"
		pointer.Value = targetA
		pointer.Parent = prototype
		local binary = encodedModel(prototype)
		const nativePath = `Right/{nativeName}.rbxm`
		measure("create-native-model", "filesystem-to-studio", function()
			request("fs", { operation = "write", path = nativePath, contentBase64 = binary })
			waitFor(function()
				const current = right:FindFirstChild(nativeName)
				return current ~= nil
					and current:FindFirstChild("Pointer") ~= nil
					and current.Pointer.Value == current:FindFirstChild("TargetA")
			end)
		end)
		const native = right[nativeName]
		targetA.Transparency = 0.25
		binary = encodedModel(prototype)
		measure("native-model-property", "filesystem-to-studio", function()
			request("fs", { operation = "write", path = nativePath, contentBase64 = binary })
			waitFor(function()
				return right[nativeName].TargetA.Transparency == 0.25
			end)
		end)
		measure("native-model-property", "studio-to-filesystem", function()
			native.TargetA.Transparency = 0.75
			nativeDisk(nativePath, function(saved)
				return saved.TargetA.Transparency == 0.75
			end)
		end)
		targetA.Transparency = 0.75
		pointer.Value = targetB
		binary = encodedModel(prototype)
		measure("instance-reference", "filesystem-to-studio", function()
			request("fs", { operation = "write", path = nativePath, contentBase64 = binary })
			waitFor(function()
				return right[nativeName].Pointer.Value == right[nativeName].TargetB
			end)
		end)
		measure("instance-reference", "studio-to-filesystem", function()
			native.Pointer.Value = native.TargetA
			nativeDisk(nativePath, function(saved)
				return saved.Pointer.Value == saved.TargetA
			end)
		end)
		fs("remove", nativePath)
		waitFor(function()
			return right:FindFirstChild(nativeName) == nil
		end)
		prototype:Destroy()

		const beforeFloatUndo = part.Transparency
		const floatName = `SyncLatencyFloat{sample}`
		const floatRecording = assert(ChangeHistoryService:TryBeginRecording(floatName))
		part.Transparency = 0.1
		const afterFloatUndo = part.Transparency
		ChangeHistoryService:FinishRecording(floatRecording, Enum.FinishRecordingOperation.Commit)
		disk("Left/Part.model.json", { contains = "0.1" })
		task.wait(0.3)
		measure("undo-float-property", "studio-to-filesystem", function()
			const canUndo, action = ChangeHistoryService:GetCanUndo()
			assert(canUndo and action == floatName, `Unexpected float undo action "{tostring(action)}".`)
			ChangeHistoryService:Undo()
			assert(part.Transparency == beforeFloatUndo, "Undo did not restore the float property.")
			disk("Left/Part.model.json", { contains = tostring(beforeFloatUndo) })
		end)
		measure("redo-float-property", "studio-to-filesystem", function()
			const canRedo, action = ChangeHistoryService:GetCanRedo()
			assert(canRedo and action == floatName, `Unexpected float redo action "{tostring(action)}".`)
			ChangeHistoryService:Redo()
			assert(part.Transparency == afterFloatUndo, "Redo did not restore the float property.")
			disk("Left/Part.model.json", { contains = "0.1" })
		end)

		const beforeUndo = value.Value
		const afterUndo = `undo_{sample}`
		const recording = ChangeHistoryService:TryBeginRecording(`SyncLatencyUser{sample}`)
		assert(recording, "Could not record a disposable user edit.")
		value.Value = afterUndo
		ChangeHistoryService:FinishRecording(recording, Enum.FinishRecordingOperation.Commit)
		disk("Left/Value.model.json", { contains = afterUndo })
		task.wait(0.3)
		measure("undo", "studio-to-filesystem", function()
			const canUndo, action = ChangeHistoryService:GetCanUndo()
			assert(canUndo and action == `SyncLatencyUser{sample}`, `Unexpected undo action "{tostring(action)}".`)
			ChangeHistoryService:Undo()
			assert(value.Value == beforeUndo, "Undo did not restore the user value.")
			disk("Left/Value.model.json", { contains = beforeUndo })
		end)
		measure("redo", "studio-to-filesystem", function()
			const canRedo, action = ChangeHistoryService:GetCanRedo()
			assert(canRedo and action == `SyncLatencyUser{sample}`, `Unexpected redo action "{tostring(action)}".`)
			ChangeHistoryService:Redo()
			assert(value.Value == afterUndo, "Redo did not restore the user edit.")
			disk("Left/Value.model.json", { contains = afterUndo })
		end, nil, true)

		const creationName = `SyncLatencyCreation{sample}`
		const creationSource = `return {sample}\n`
		const createdForHistory = Instance.new("ModuleScript")
		createdForHistory.Name = creationName
		createdForHistory.Source = creationSource
		const creationRecording = assert(ChangeHistoryService:TryBeginRecording(creationName))
		createdForHistory.Parent = left
		ChangeHistoryService:FinishRecording(creationRecording, Enum.FinishRecordingOperation.Commit)
		const creationPath = `Left/{creationName}.luau`
		disk(creationPath, { content = creationSource })
		task.wait(0.3)
		measure("undo-creation", "studio-to-filesystem", function()
			const canUndo, action = ChangeHistoryService:GetCanUndo()
			assert(canUndo and action == creationName, `Unexpected creation undo action "{tostring(action)}".`)
			ChangeHistoryService:Undo()
			assert(createdForHistory.Parent == nil, "Undo did not detach the created instance.")
			disk(creationPath, { exists = false })
		end, function()
			const canRedo, action = ChangeHistoryService:GetCanRedo()
			assert(canRedo and action == creationName, "The deletion acknowledgement erased creation redo.")
		end)
		measure("redo-creation", "studio-to-filesystem", function()
			const canRedo, action = ChangeHistoryService:GetCanRedo()
			assert(canRedo and action == creationName, `Unexpected creation redo action "{tostring(action)}".`)
			ChangeHistoryService:Redo()
			assert(
				left:FindFirstChild(creationName) == createdForHistory,
				"Redo did not restore the original created instance."
			)
			disk(creationPath, { content = creationSource })
		end, function()
			assert(createdForHistory.Source == creationSource, "Creation redo changed stored Source.")
			assert(
				ScriptEditorService:GetEditorSource(createdForHistory) == creationSource,
				"Creation redo changed editor Source."
			)
		end)
		createdForHistory:Destroy()
		disk(creationPath, { exists = false })
	end

	measure("reconnect", "connection", function()
		api.disconnect()
		const result = api.connectAndAccept("127.0.0.1", tostring(config.rojoPort), 60)
		assert(result.success, result.error)
	end)
	api.disconnect()
	Roact.unmount(mounted)
	mounted = nil
end

const success, failure = xpcall(main, debug.traceback)
if api then
	pcall(api.disconnect)
end
if mounted then
	pcall(function()
		const Rojo = ReplicatedStorage.Rojo
		require(Rojo.Packages.Roact).unmount(mounted)
	end)
end
if settings and savedSettings then
	settings._values = savedSettings
end
request("finish", { success = success, error = if success then nil else tostring(failure) })
assert(success, failure)
