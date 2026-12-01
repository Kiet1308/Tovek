-- Loops that only a `return` of a loop inside them leaves.
local function find(next)
	while true do
		for _, item in next() do
			if item.found then
				return item.name
			end
		end
	end
end

local function retry(step, limit)
	while true do
		local value = step()
		while value > limit do
			if step() == 0 then
				step(value)
				return value
			end
			for i = 1, value do
				step(i)
			end
		end
	end
end

local function sample(trials, draw)
	while true do
		local k = draw()
		if k > 10 then
			if k > trials or k == 0 then
				continue
			end
			k *= draw()
		end
		for i = 1, k do
			draw()
		end
		if draw() == 1 then
			continue
		end
		return k
	end
end

return { find = find, retry = retry, sample = sample }
