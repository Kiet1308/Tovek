-- A parameter whose own value nothing reads, held by a closure.
local tabs = {}
tabs.resume = function(snapshot)
	snapshot = tabs.load()
	return function()
		return snapshot, tabs.generation
	end
end
tabs.load = function() return "loaded" end
tabs.generation = 2
for _, f in { tabs.resume } do
	print(f("ignored")())
end
