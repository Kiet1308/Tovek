local out = {}
local function emit(...)
	local t = table.pack(...)
	for i = 1, t.n do t[i] = tostring(t[i]) end
	out[#out + 1] = table.concat(t, ",")
end
local obj = { a = 1, b = "x", list = { 3, 1, 2 } }
local function main0()
	local n7 = (true and (1 - obj.a) or math.max(0, 2))
	local f9 = function(x10) return x10 + n7 end
	emit(f9(n7))
end
emit("ret", pcall(main0))
for _, line in out do print((string.gsub(line, "%w+: 0x%x+", "@"))) end
