local M = {}

-- Nothing reads `choose` any more: the call of `fill` takes its register.
function M.same(data)
	local function fill()
		data = if data then data else {}
	end
	local function choose(x)
		print(first or Util.func, x)
	end
	fill()
	choose(1)
	fill()
	choose(2)
end

-- Here only the function made later needs it.
function M.within(data)
	local function fill()
		data = if data then data else {}
	end
	local function choose(x)
		return first or Util.func
	end
	fill()
	local function pass(...)
		return choose(...)
	end
	return pass
end

local function mix(r, g, b, a)
	return (r * 3 + g * 5 + b * 7 + a * 11) % 64
end

-- `alpha` is made between what becomes the arguments of `mix`.
function M.between(index)
	local r = bit32.extract(pixel, 0, 8)
	local g = bit32.extract(pixel, 8, 8)
	local function alpha(p) return bit32.extract(p, 24, 8) end
	local a = alpha(pixel)
	buffer.writeu32(index, mix(r, g, 1, a) * 4, pixel)
end

-- The store of it does what it does.
local Box = {}
function Box:set(key, value) self[key] = value end
M.Box = Box

return M
