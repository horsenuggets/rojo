--[[

hasDataModelChanges.spec

Checks that no-op patches preserve redo without hiding real changes or uncertain reads.

--]]

return function()
	const InstanceMap = require("../InstanceMap")
	const MessagePack = require("../../Packages/msgpack")
	const PatchSet = require("../PatchSet")
	const hasDataModelChanges = require("./hasDataModelChanges")

	local instanceMap, parent, value

	const function readSource(instance)
		return instance.Source
	end

	const function propertyPatch(properties)
		const patch = PatchSet.newEmpty()
		table.insert(patch.updated, { id = "VALUE", changedProperties = properties })
		return patch
	end

	beforeEach(function()
		parent = Instance.new("Folder")
		value = Instance.new("NumberValue")
		value.Name = "Value"
		value.Value = 1
		value.Parent = parent
		instanceMap = InstanceMap.new()
		instanceMap:insert("PARENT", parent)
		instanceMap:insert("VALUE", value)
	end)

	afterEach(function()
		value:Destroy()
		parent:Destroy()
	end)

	it("ignores empty and metadata-only patches without reading Source", function()
		const function unexpectedRead()
			error("Metadata must not read Source.")
		end
		expect(hasDataModelChanges(instanceMap, PatchSet.newEmpty(), unexpectedRead)).to.equal(false)
		const patch = propertyPatch({})
		patch.updated[1].changedMetadata = { ignoreUnknownInstances = true }
		expect(hasDataModelChanges(instanceMap, patch, unexpectedRead)).to.equal(false)
		patch.updated[1].changedProperties = nil
		expect(hasDataModelChanges(instanceMap, patch, unexpectedRead)).to.equal(false)
	end)

	it("compares scalar updates exactly including tiny numeric changes", function()
		expect(hasDataModelChanges(instanceMap, propertyPatch({ Value = { Float64 = 1 } }), readSource)).to.equal(false)
		expect(hasDataModelChanges(instanceMap, propertyPatch({ Value = { Float64 = 2 } }), readSource)).to.equal(true)
		expect(hasDataModelChanges(instanceMap, propertyPatch({ Value = { Float64 = 1.000001 } }), readSource)).to.equal(
			true
		)
		expect(hasDataModelChanges(instanceMap, propertyPatch({ Archivable = { Bool = true } }), readSource)).to.equal(
			false
		)
		expect(hasDataModelChanges(instanceMap, propertyPatch({ Archivable = { Bool = false } }), readSource)).to.equal(
			true
		)
	end)

	it("compares Float32 acknowledgements after exact engine rounding", function()
		const part = Instance.new("Part")
		part.Parent = parent
		part.Transparency = 0.1
		instanceMap:insert("PART", part)
		const patch = PatchSet.newEmpty()
		const properties = { Transparency = { Float32 = 0.1 } }
		table.insert(patch.updated, { id = "PART", changedProperties = properties })
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		properties.Transparency.Float32 = 0.100001
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("compares matching NaNs after transport without hiding finite changes", function()
		const nan = 0 / 0
		value.Value = nan
		for _, encoded in { { Float64 = nan }, { Float32 = nan } } do
			const patch = MessagePack.decode(MessagePack.encode(propertyPatch({ Value = encoded })))
			expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		end
		expect(hasDataModelChanges(instanceMap, propertyPatch({ Value = { Float64 = 1 } }), readSource)).to.equal(true)
		value:SetAttribute("Position", Vector3.new(nan, 1, 2))
		const attributes = { Position = { Vector3 = { nan, 1, 2 } } }
		const patch =
			MessagePack.decode(MessagePack.encode(propertyPatch({ Attributes = { Attributes = attributes } })))
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		patch.updated[1].changedProperties.Attributes.Attributes.Position.Vector3[2] = 1.000001
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("compares tag membership without depending on order or duplicate entries", function()
		const collectionService = game:GetService("CollectionService")
		collectionService:AddTag(value, "A")
		collectionService:AddTag(value, "B")
		const current = collectionService:GetTags(value)
		const tags = table.freeze({ current[2], current[1], current[2] })
		const patch = propertyPatch({ Tags = { Tags = tags } })
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		expect(tags[1]).to.equal(current[2])
		patch.updated[1].changedProperties.Tags.Tags = { current[1] }
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		patch.updated[1].changedProperties.Tags.Tags = { current[1], current[2], "C" }
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("records read-only writes that can trigger replacement fallback", function()
		const patch = propertyPatch({ ClassName = { String = value.ClassName } })
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("compares names and parents to actual instances rather than map metadata", function()
		const patch = propertyPatch({})
		const update = patch.updated[1]
		update.changedName = value.Name
		update.changedParent = "PARENT"
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		value.Name = "Edited"
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		update.changedName = value.Name
		const otherParent = Instance.new("Folder")
		otherParent.Parent = parent
		instanceMap:insert("OTHER", otherParent)
		update.changedParent = "OTHER"
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		update.changedParent = "MISSING"
		value.Parent = nil
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		value.Parent = parent
	end)

	it("merges unmanaged attributes before comparing exact managed values", function()
		value:SetAttribute("Health", 1)
		value:SetAttribute("Rojo_Id", "keep")
		value:SetAttribute("__RojoPlus_LiveEditSessionId", "keep")
		const attributes = { Health = { Float64 = 1 }, Rojo_Id = { String = "ignored" } }
		const patch = propertyPatch({ Attributes = { Attributes = attributes } })
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		expect(value:GetAttribute("Rojo_Id")).to.equal("keep")
		expect(attributes.Rojo_Id.String).to.equal("ignored")
		attributes.Health.Float64 = 1.000001
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		attributes.Health.Float64 = 1
		attributes.Added = { Bool = true }
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		attributes.Added = nil
		value:SetAttribute("Stale", "remove")
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		value:SetAttribute("Stale", nil)
		attributes.Health = nil
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("ignores incoming unmanaged attributes absent from Studio", function()
		const patch = propertyPatch({
			Attributes = { Attributes = { Rojo_Target_PrimaryPart = { String = "ignored" } } },
		})
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
	end)

	it("resolves matching, changed, null, and missing references", function()
		const reference = Instance.new("ObjectValue")
		reference.Parent = parent
		instanceMap:insert("REFERENCE", reference)
		const patch = PatchSet.newEmpty()
		const properties = { Value = { Ref = "00000000000000000000000000000000" } }
		table.insert(patch.updated, { id = "REFERENCE", changedProperties = properties })
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		properties.Value.Ref = "VALUE"
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		reference.Value = value
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		properties.Value.Ref = "PARENT"
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		properties.Value.Ref = "MISSING"
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		properties.Value.Ref = "00000000000000000000000000000000"
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("compares numeric enum encodings to the reflected item exactly", function()
		const part = Instance.new("Part")
		part.Parent = parent
		instanceMap:insert("PART", part)
		const patch = PatchSet.newEmpty()
		const properties = { Material = { Enum = part.Material.Value } }
		table.insert(patch.updated, { id = "PART", changedProperties = properties })
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		properties.Material.Enum += 0.000001
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("uses editor text instead of stored Source without mutating the patch or operations", function()
		const source = Instance.new("ModuleScript")
		source.Source = "return 1"
		source.Parent = parent
		instanceMap:insert("SCRIPT", source)
		const operation = table.freeze({ Revision = 1 })
		const patch = table.freeze({
			added = table.freeze({}),
			removed = table.freeze({}),
			sourceOperations = table.freeze({ SCRIPT = operation }),
			updated = table.freeze({
				table.freeze({
					id = "SCRIPT",
					changedProperties = table.freeze({ Source = table.freeze({ String = "return 2" }) }),
				}),
			}),
		})
		local editorText = "return 2"
		const function readEditor(instance)
			expect(instance).to.equal(source)
			return editorText
		end
		expect(hasDataModelChanges(instanceMap, patch, readEditor)).to.equal(false)
		expect(source.Source).to.equal("return 1")
		expect(patch.sourceOperations.SCRIPT).to.equal(operation)
		editorText = source.Source
		expect(hasDataModelChanges(instanceMap, patch, readEditor)).to.equal(true)
	end)

	it("counts new additions but skips already mapped announcements", function()
		const patch = PatchSet.newEmpty()
		patch.added.VALUE = {
			Id = "VALUE",
			Name = "Ignored announcement",
			ClassName = "Folder",
			Parent = "PARENT",
			Properties = {},
			Children = {},
		}
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		table.insert(patch.removed, "VALUE")
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		patch.removed = {}
		patch.added.NEW = patch.added.VALUE
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("counts removals and class replacements even when the class name matches", function()
		for _, removed in { "VALUE", value } do
			const patch = PatchSet.newEmpty()
			table.insert(patch.removed, removed)
			expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		end
		const patch = propertyPatch({})
		patch.updated[1].changedClassName = value.ClassName
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		patch.updated[1].changedClassName = "Folder"
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
	end)

	it("ignores already-applied removals while retaining remove-and-add replacements", function()
		value.Parent = nil
		for _, removed in { "VALUE", value, "MISSING" } do
			const patch = PatchSet.newEmpty()
			table.insert(patch.removed, removed)
			expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
		end
		const patch = PatchSet.newEmpty()
		table.insert(patch.removed, "VALUE")
		patch.added.VALUE = {
			Id = "VALUE",
			Name = "Restored",
			ClassName = "NumberValue",
			Parent = "PARENT",
			Properties = {},
			Children = {},
		}
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(true)
		value.Parent = parent
	end)

	it("does not record protected removals that only retire mappings", function()
		instanceMap.fromIds.WORKSPACE = game:GetService("Workspace")
		const patch = PatchSet.newEmpty()
		table.insert(patch.removed, "WORKSPACE")
		expect(hasDataModelChanges(instanceMap, patch, readSource)).to.equal(false)
	end)

	it("skips decoded unknown properties but counts missing targets and undecodable values", function()
		const missing = propertyPatch({})
		missing.updated[1].id = "MISSING"
		expect(hasDataModelChanges(instanceMap, missing, readSource)).to.equal(true)
		expect(hasDataModelChanges(instanceMap, propertyPatch({ UnknownProperty = { String = "x" } }), readSource)).to.equal(
			false
		)
		expect(hasDataModelChanges(instanceMap, propertyPatch({ UnknownProperty = { UnknownType = 1 } }), readSource)).to.equal(
			true
		)
		expect(hasDataModelChanges(instanceMap, propertyPatch({ Value = { UnknownType = 1 } }), readSource)).to.equal(
			true
		)
		expect(hasDataModelChanges(instanceMap, propertyPatch({ Value = { Vector3 = false } }), readSource)).to.equal(
			true
		)
	end)

	it("counts unreadable editor text conservatively", function()
		const source = Instance.new("ModuleScript")
		source.Parent = parent
		instanceMap:insert("SCRIPT", source)
		const patch = propertyPatch({ Source = { String = "" } })
		patch.updated[1].id = "SCRIPT"
		expect(hasDataModelChanges(instanceMap, patch, function()
			error("Editor unavailable.")
		end)).to.equal(true)
		expect(hasDataModelChanges(instanceMap, patch, function()
			return nil
		end)).to.equal(true)
	end)
end
