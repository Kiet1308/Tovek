--!native
local tree = {}

local function isRed(node)
	return node ~= nil and node.color == "red"
end

local function lean(node, side: string)
	local child = node[side]
	node[side] = child.other
	child.other = node
	child.color = node.color
	return child
end

local function indent(mark: string, width: number, depth: number)
	if depth == 0 then
		return ""
	end
	return string.rep(mark, width * depth)
end

function tree.balance(root)
	if isRed(root.right) then
		root = lean(root, "right")
	end
	if isRed(root.left) and isRed(root.left.left) then
		root = lean(root, "left")
	end
	return root
end

function tree.write(node, state)
	local pretty = state.pretty
	local before = pretty and "\n" .. indent(state.mark, state.width, state.depth) or ""
	-- A variable of the caller is one, whatever the parameter does in its register.
	local width = state.width * 2
	local behind = indent(state.mark, width, 1)
	return before .. node.name .. behind .. width
end

local leaf = { name = "a", color = "red" }
local root = { name = "b", right = { name = "c", color = "red", other = leaf } }
local state = { pretty = true, mark = "-", width = 2, depth = 1 }
print(tree.balance(root).name, tree.write(root, state))
print(tree.write(leaf, { mark = " ", width = 1 }))
return tree
