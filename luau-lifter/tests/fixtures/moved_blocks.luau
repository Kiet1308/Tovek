local function first(list, wanted)
	for index, item in list do
		if item == wanted then
			return index
		end
	end
	return nil
end
local function only(list)
	for _, item in list do
		return item
	end
end
local function count(limit)
	local sum = 0
	local at = 0
	while at < limit do
		at += 1
		if at % 2 == 0 or at == 5 then
			continue
		end
		if sum > 20 then
			print("enough")
			break
		end
		for step = 1, at do
			sum += step
		end
	end
	repeat
		sum -= 3
		local low = sum < 0
	until low
	return sum, at > 3
end
print(first({ "a", "b", "c" }, "b"), first({}, 1), only({ 7 }))
if count(3) == count(4) then
	print("same")
elseif count(6) then
	print("other", count(9))
else
	print("none")
end
