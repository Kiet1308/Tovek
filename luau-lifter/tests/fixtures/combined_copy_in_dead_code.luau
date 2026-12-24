local signal = ...

local function counter(step)
	local count = 0
	local function add(by)
		count += by * step
		print(count)
	end
	return function(times)
		if times > 0 then
			add(times)
		end
		add(1)
	end
end

while true do
	signal:Wait()
end

counter(2)(3)
