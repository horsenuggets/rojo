return function()
	local Reconciler = require(script.Parent)

	local function noStep() end

	describe("hydratedAll", function()
		local function virtualTree()
			return {
				ROOT = { Name = "Game", ClassName = "DataModel", Children = { "WORKSPACE", "AVATAR" } },
				WORKSPACE = { Name = "Workspace", ClassName = "Workspace", Children = {} },
				-- A service no plugin can reach, which a diff never tries to add either.
				AVATAR = { Name = "AvatarSettings", ClassName = "AvatarSettings", Children = { "RULES" } },
				RULES = { Name = "DefaultAvatarRules", ClassName = "AvatarRules", Children = {} },
			}
		end

		local function reconciler()
			return Reconciler.new({ fromIds = { ROOT = game, WORKSPACE = workspace } })
		end

		it("should pass over unreachable services like a diff does", function()
			expect(reconciler():hydratedAll(virtualTree(), "ROOT", noStep)).to.equal(true)
		end)

		it("should report a creatable instance missing under the DataModel", function()
			local tree = virtualTree()
			tree.FOLDER = { Name = "Folder", ClassName = "Folder", Children = {} }
			table.insert(tree.ROOT.Children, "FOLDER")
			expect(reconciler():hydratedAll(tree, "ROOT", noStep)).to.equal(false)
		end)

		it("should report any instance missing below a service", function()
			local tree = virtualTree()
			tree.PART = { Name = "Part", ClassName = "Part", Children = {} }
			table.insert(tree.WORKSPACE.Children, "PART")
			expect(reconciler():hydratedAll(tree, "ROOT", noStep)).to.equal(false)
		end)
	end)
end
