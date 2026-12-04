--[[

SharedAPI

Exposes a shared.RojoPlus API that allows external code (such as
the Studio MCP) to programmatically interact with the Rojo+
plugin. This enables automated workflows like connecting to a
serve session, accepting sync confirmations, and checking
connection status without manual UI interaction.

The same API is also published as shared.Rojo for existing
scripts, unless another Rojo build already holds that name.
Use shared.RojoPlus to always reach Rojo+.

API (shown as shared.Rojo, identical under shared.RojoPlus):
> shared.Rojo.connect(host?, port?) - Connect to a Rojo
  serve session
> shared.Rojo.disconnect() - Disconnect from the current
  session
> shared.Rojo.accept() - Accept a pending sync confirmation
> shared.Rojo.abort() - Abort a pending sync confirmation
> shared.Rojo.getStatus() - Get the current connection status
> shared.Rojo.getAddress() - Get the current host and port
> shared.Rojo.connectAndAccept(host?, port?, timeout?) -
  Connect and auto-accept confirmation
> shared.Rojo.setTwoWaySync(enabled) - Configure two-way sync before connecting
> shared.Rojo.getTwoWaySync() - Get whether two-way sync is enabled
> shared.Rojo.setTwoWaySyncAuthority(authority) - Choose "Filesystem" or "Studio" to
  win when a two-way sync edit meets an unseen file change, applied from the next write
> shared.Rojo.getTwoWaySyncAuthority() - Get the current two-way sync authority
> shared.Rojo.getSyncResults() - Get write outcomes and protected forward-apply completion
  or partial failure results
> shared.Rojo.getConfirmationSummary(limit?, offset?) - Describe one bounded confirmation
  page with complete counts and explicit completeness
> shared.Rojo.getNotifications() - Get current write and connection notifications
> shared.Rojo.clearSyncResults() - Clear recorded write outcomes
> shared.Rojo.listSourceCheckpoints() - List durable displaced drafts
> shared.Rojo.readSourceCheckpoint(id) - Read a recovery draft without applying it
> shared.Rojo.discardSourceCheckpoint(id) - Explicitly discard a recovery draft
> shared.Rojo.restoreSourceCheckpoint(id, instanceId, expectedSource) - Restore a draft
  as a new local edit only if the target identity and current editor text still match
> shared.Rojo.syncbackFromStudio(host?, port?) - Send the open place to
  `rojo syncback --from-studio`

--]]

const RunService = game:GetService("RunService")

const Rojo = script:FindFirstAncestor("Rojo")
const Packages = Rojo.Packages

const Log = require(Packages.Log)

const Config = require(script.Parent.Config)
const Settings = require(script.Parent.Settings)
const StudioSyncback = require(script.Parent.StudioSyncback)
const summarizePatch = require(script.Parent.summarizePatch)

const SharedAPI = {}

local registeredApp = nil
local registeredApi = nil

-- Unique to Rojo+, so it's always claimed.
const OWN_NAME = "RojoPlus"
-- Kept for existing scripts. Another Rojo build may use it too, so it's only
-- claimed when free.
const SHARED_NAME = "Rojo"

--[[
	Publishes `api` into `globals` (normally `shared`). Never replaces another
	build's `shared.Rojo`.
]]
function SharedAPI.claimGlobals(globals, api)
	globals[OWN_NAME] = api
	if globals[SHARED_NAME] == nil then
		globals[SHARED_NAME] = api
	end
end

--[[
	Removes `api` from `globals`, leaving any name that now points at something
	else alone.
]]
function SharedAPI.releaseGlobals(globals, api)
	for _, name in { OWN_NAME, SHARED_NAME } do
		if api ~= nil and globals[name] == api then
			globals[name] = nil
		end
	end
end

-- A session captures its two-way sync option when it starts connecting, so the
-- setting can only change while no session is starting, confirming, or running.
const ACTIVE_SESSION_STATUSES = {
	Confirming = true,
	Connected = true,
	Connecting = true,
}

function SharedAPI.canConfigureTwoWaySync(appStatus)
	return not ACTIVE_SESSION_STATUSES[appStatus]
end

-- Each write carries the authority, so unlike two-way sync itself it can be
-- changed mid-session and only needs to be a known value.
function SharedAPI.isWriteAuthority(authority)
	return authority == "Filesystem" or authority == "Studio"
end

function SharedAPI.canSyncbackFromStudio(app)
	assert(app == nil or type(app) == "table", "Syncback policy requires an App or nil.")
	return app == nil or app.serveSession == nil or app.serveSession:getSyncDirection() ~= "fs-to-studio"
end

function SharedAPI.describeStatus(app)
	assert(app == nil or type(app) == "table", "Status requires an App or nil.")
	if app == nil then
		return { status = "Unloaded" }
	end
	const result = {
		status = app.state.appStatus,
		syncDirection = if app.serveSession then app.serveSession:getSyncDirection() else nil,
		forwardSyncPolicy = if app.serveSession and app.serveSession.getForwardSyncPolicy
			then app.serveSession:getForwardSyncPolicy()
			else nil,
	}
	if result.status == "Connected" then
		result.projectName = app.state.projectName
		result.address = app.state.address
	elseif result.status == "Error" then
		result.error = app.state.errorMessage
	end
	return result
end

function SharedAPI.describeConfirmation(app, limit, offset)
	if app == nil then
		return { success = false, error = "Rojo+ plugin is not loaded" }
	end
	if app.state.appStatus ~= "Confirming" then
		return { success = false, error = "Not in confirming state" }
	end
	const confirmData = app.state.confirmData
	const success, summary = pcall(function()
		assert(confirmData ~= nil, "Confirmation data is unavailable.")
		-- Protected confirmations must retain their original guard, never capture a
		-- fresh baseline here. Ordinary callers may still have no access guard.
		assert(
			not (confirmData.serverInfo and confirmData.serverInfo.forwardSyncPolicy) or confirmData.checkAccess ~= nil,
			"Confirmation access guard is unavailable."
		)
		const function check(instance)
			assert(
				app.state.appStatus == "Confirming" and app.state.confirmData == confirmData,
				"Confirmation was replaced."
			)
			if confirmData.checkAccess then
				confirmData.checkAccess(instance)
			end
		end
		return summarizePatch(confirmData.patch, confirmData.instanceMap, limit or 100, offset, check)
	end)
	if not success then
		-- Guard/native errors can themselves contain protected identities. Discard
		-- both the error and any partial page rather than stringify either of them.
		return {
			success = false,
			error = "Unable to safely summarize this confirmation. Check page arguments or reconnect to review a fresh patch.",
		}
	end
	summary.forwardSyncPolicy = confirmData.serverInfo and confirmData.serverInfo.forwardSyncPolicy
	summary.success = true
	return summary
end

function SharedAPI.register(app)
	if not RunService:IsEdit() then
		return
	end

	registeredApp = app

	const api = {}

	function api.connect(host, port)
		if registeredApp == nil then
			return {
				success = false,
				error = "Rojo+ plugin is not loaded",
			}
		end

		if host then
			registeredApp.setHost(tostring(host))
		end
		if port then
			registeredApp.setPort(tostring(port))
		end

		registeredApp:startSession()

		return {
			success = true,
		}
	end

	function api.disconnect()
		if registeredApp == nil then
			return {
				success = false,
				error = "Rojo+ plugin is not loaded",
			}
		end

		registeredApp:endSession()

		return {
			success = true,
		}
	end

	function api.accept()
		if registeredApp == nil then
			return {
				success = false,
				error = "Rojo+ plugin is not loaded",
			}
		end

		if registeredApp.state.appStatus ~= "Confirming" then
			return {
				success = false,
				error = "Not in confirming state, current status is " .. tostring(registeredApp.state.appStatus),
			}
		end

		registeredApp.confirmationBindable:Fire("Accept")

		return {
			success = true,
		}
	end

	function api.abort()
		if registeredApp == nil then
			return {
				success = false,
				error = "Rojo+ plugin is not loaded",
			}
		end

		if registeredApp.state.appStatus ~= "Confirming" then
			return {
				success = false,
				error = "Not in confirming state, current status is " .. tostring(registeredApp.state.appStatus),
			}
		end

		registeredApp.confirmationBindable:Fire("Abort")

		return {
			success = true,
		}
	end

	function api.getStatus()
		return SharedAPI.describeStatus(registeredApp)
	end

	function api.getAddress()
		if registeredApp == nil then
			return {
				host = Config.defaultHost,
				port = Config.defaultPort,
			}
		end

		const host = registeredApp.host:getValue()
		const port = registeredApp.port:getValue()

		return {
			host = if #host > 0 then host else Config.defaultHost,
			port = if #port > 0 then port else Config.defaultPort,
		}
	end

	function api.setTwoWaySync(enabled)
		if registeredApp == nil then
			return {
				success = false,
				error = "Rojo+ plugin is not loaded",
			}
		end

		if not SharedAPI.canConfigureTwoWaySync(registeredApp.state.appStatus) then
			return {
				success = false,
				error = "Two-way sync must be configured before connecting",
			}
		end

		Settings:set("twoWaySync", enabled == true)

		return {
			success = true,
			enabled = enabled == true,
		}
	end

	function api.getTwoWaySync()
		return {
			enabled = Settings:get("twoWaySync"),
		}
	end

	function api.setTwoWaySyncAuthority(authority)
		if not SharedAPI.isWriteAuthority(authority) then
			return {
				success = false,
				error = `Two-way sync authority must be "Filesystem" or "Studio", not {tostring(authority)}`,
			}
		end

		Settings:set("twoWaySyncAuthority", authority)

		return {
			success = true,
			authority = authority,
		}
	end

	function api.getTwoWaySyncAuthority()
		return {
			authority = Settings:get("twoWaySyncAuthority"),
		}
	end

	function api.getConfirmationSummary(limit, offset)
		return SharedAPI.describeConfirmation(registeredApp, limit, offset)
	end

	function api.getNotifications()
		local notifications = {}
		for id, notification in pairs(registeredApp.state.notifications) do
			notifications[id] = {
				text = notification.text,
				isFullscreen = notification.isFullscreen == true,
			}
		end

		return notifications
	end

	function api.getSyncResults()
		if registeredApp.serveSession == nil then
			return {}
		end

		return registeredApp.serveSession:getSyncResults()
	end

	function api.clearSyncResults()
		if registeredApp.serveSession ~= nil then
			registeredApp.serveSession:clearSyncResults()
		end

		return {
			success = true,
		}
	end

	const function sourceCheckpointRequest(method, ...)
		if registeredApp == nil or registeredApp.serveSession == nil then
			return { success = false, error = "Rojo+ is not connected." }
		end
		const success, result = registeredApp.serveSession[method](registeredApp.serveSession, ...):await()
		if not success then
			return { success = false, error = tostring(result) }
		end
		result.success = true
		return result
	end

	function api.listSourceCheckpoints()
		return sourceCheckpointRequest("listSourceCheckpoints")
	end

	function api.readSourceCheckpoint(checkpointId)
		return sourceCheckpointRequest("readSourceCheckpoint", checkpointId)
	end

	function api.discardSourceCheckpoint(checkpointId)
		return sourceCheckpointRequest("discardSourceCheckpoint", checkpointId)
	end

	function api.restoreSourceCheckpoint(checkpointId, instanceId, expectedSource)
		return sourceCheckpointRequest("restoreSourceCheckpoint", checkpointId, instanceId, expectedSource)
	end

	function api.flush()
		if registeredApp.serveSession == nil then
			return {
				success = false,
				error = "Rojo+ is not connected",
			}
		end

		return registeredApp.serveSession:flushChanges()
	end

	function api.connectAndAccept(host, port, timeout)
		if registeredApp == nil then
			return {
				success = false,
				error = "Rojo+ plugin is not loaded",
			}
		end

		timeout = timeout or 10

		if host then
			registeredApp.setHost(tostring(host))
		end
		if port then
			registeredApp.setPort(tostring(port))
		end

		registeredApp:startSession()

		const startTime = os.clock()
		while os.clock() - startTime < timeout do
			const status = registeredApp.state.appStatus

			if status == "Confirming" then
				const info = registeredApp.state.confirmData and registeredApp.state.confirmData.serverInfo
				if info and info.forwardSyncPolicy and info.forwardSyncPolicy.requireInitialConfirmation then
					return {
						success = false,
						error = "This session requires explicit preview and acceptance. It remains paused for confirmation.",
					}
				end
				registeredApp.confirmationBindable:Fire("Accept")
			elseif status == "Connected" then
				return {
					success = true,
					projectName = registeredApp.state.projectName,
					address = registeredApp.state.address,
				}
			elseif status == "Error" then
				return {
					success = false,
					error = registeredApp.state.errorMessage,
				}
			end

			task.wait(0.1)
		end

		return {
			success = false,
			error = `Timed out after {timeout} seconds, current ` .. `status is {registeredApp.state.appStatus}`,
		}
	end

	function api.syncbackFromStudio(host, port)
		if registeredApp == nil then
			return {
				success = false,
				error = "Rojo+ plugin is not loaded",
			}
		end
		if not SharedAPI.canSyncbackFromStudio(registeredApp) then
			return { success = false, error = "The filesystem-only session prohibits Studio syncback writes." }
		end

		const address = api.getAddress()
		host = if host then tostring(host) else address.host
		port = if port then tostring(port) else address.port

		const _, result = StudioSyncback.run(StudioSyncback.baseUrl(host, port)):await()
		return result
	end

	function api.clearKnownProjects()
		if registeredApp == nil then
			return {
				success = false,
				error = "Rojo+ plugin is not loaded",
			}
		end

		table.clear(registeredApp.knownProjects)

		return {
			success = true,
		}
	end

	registeredApi = api
	SharedAPI.claimGlobals(shared, api)
	Log.trace("Registered shared.RojoPlus API")
end

function SharedAPI.unregister()
	registeredApp = nil
	SharedAPI.releaseGlobals(shared, registeredApi)
	registeredApi = nil
	Log.trace("Unregistered shared.RojoPlus API")
end

return SharedAPI
