-- Open call results as the last arguments of builtins.
local log = {}
local function f(...) log[#log + 1] = "f" return ... end
local m, s, tb = math, string, table
local fire = { FireServer = function(self, ...) return "fired", ... end }
local function many() log[#log + 1] = "many" return 4, 2 end
local function args() return table.unpack({ 7, 8, nil, 9 }, 1, 4) end
print(pcall(fire.FireServer, fire, many()))
print(pcall(f, args()))
local ok, a, b = pcall(fire.FireServer, fire, table.unpack({ 1, 2, 3 }))
print(ok, a, b)
print(select("#", pcall(f, args())), pcall(error, f("x")))
print(xpcall(f, function(e) return "handled " .. tostring(e) end, many()))
print(m.max(many()), m.min(1, many()), s.format("%d %d", many()), tb.concat(f({ 1, 2 })))
local function up() return m.max(many()), pcall(m.max, many()) end
print(up())
local function ret() return pcall(f, many()) end
print(ret())
local t = { pcall(f, many()) }
print(#t, table.concat(log, " "))
pcall(f, many())
task = { spawn = function(fn, ...) return fn(...) end }
print(task.spawn(pcall, f, many()))
