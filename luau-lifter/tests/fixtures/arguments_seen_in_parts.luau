local store = {}

-- Two halves of `by` are worked out by the compiler, each on its own.
local function widen(high: number, low: number, by: number)
	local first = bit32.band(by, 0xFFFF)
	local second = bit32.rshift(by, 16)
	local sum = high * first + low * second
	print("widen", first, second)
	return sum % 65536, low * first
end

-- One field shows, and nothing says what the other bits are.
local function flags(packed: number, name: string)
	print(name, bit32.extract(packed, 4, 4), bit32.btest(packed, 16))
end

-- The compiler turns `from + i` round once it knows `from`.
local function place(from: number, name: string)
	for i = 1, #name do
		store[from + i] = string.byte(name, i)
	end
end

local a, b = widen(#store, 7, 0x85EBCA87)
local c, d = widen(0, a, 3)
print(a, b, c, d)

flags(0x50, "small")
flags(#store, "other")

place(300, tostring(a))
place(#store, "a longer name")
print(store[301], store[302], #store)

-- `false` would do the same as `""`, but nobody would write it.
local function show(text: string?)
	store.visible = text ~= nil
	store.text = text or ""
end

show("")
show(nil)
show("done")
print(store.visible, store.text)
