local function first(count)
	for i = 1, count do
		break
	end
end
local function guarded(count, items)
	local near = 1e-7
	for i = 1, count do
		if near ~= 1 then
			break
		end
		for j = 1, 3 do
			print(j)
		end
	end
end
local function each(items)
	for key, item in items do
		break
	end
end
first(2)
guarded(3)
each({ 1 })
