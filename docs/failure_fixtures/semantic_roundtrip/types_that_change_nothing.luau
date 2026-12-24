-- Every parameter here is used as one type and, without a name of its own, may
-- get that type written. None of them may change what the program does: `object`
-- has arithmetic of its own and sees on which side of `*` and `+` it stands.
local M = {}

local side = {
	__mul = function(left, right)
		return if type(left) == "number" then "number first" else "object first"
	end,
	__add = function(left, right)
		return if type(left) == "number" then "number first" else "object first"
	end,
	__mod = function()
		return 1
	end,
}

function M.twice(p)
	if p % 2 == 1 then
		return 2 * p, 2 + p
	end
	return p
end

function M.nested(p)
	local q = p
	return if p == 0 then 0 else 3 * (q - 1) + 2 * -p
end

function M.half(p)
	p = math.max(p, 1)
	return p / 2, math.floor(p)
end

function M.shout(p)
	return string.upper(p) .. "!"
end

function M.pick(p)
	if p == "first" then
		return 1
	elseif p == "second" then
		return 2
	end
	return nil
end

function M.padded(p, q)
	return string.rep(" ", q or 2) .. (p or "nothing")
end

local function isWhole(p)
	local text = M.kind(p)
	return text == "number" and p % 1 == 0
end

function M.kind(p)
	return type(p)
end

local object = setmetatable({}, side)
print(M.twice(4), M.twice(5))
print(M.twice(object))
print(M.nested(5), M.nested(0))
print(M.half(7))
print(M.shout("hey"))
print(M.pick("first"), M.pick("second"), M.pick("third"))
print(M.padded("a", 4), M.padded("b"), M.padded())
print(isWhole(3), isWhole(2.5), isWhole("text"))

local keys = setmetatable({}, {
	__index = function(_, p)
		return if p == "size" then 3 else p
	end,
})
print(keys.size, keys.other, keys[5])
