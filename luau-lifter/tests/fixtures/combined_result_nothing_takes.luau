local function pick(first, value)
	if first then
		return value, nil, 0.5 + value
	end
	Next()
	return nil
end
local a, b, c, d = pick(false, 255)
print(b)
if Next(b) == b then
	a = d
end
print(a, b, c, d)
local e, f = pick(true, 7)
print(e, f)
