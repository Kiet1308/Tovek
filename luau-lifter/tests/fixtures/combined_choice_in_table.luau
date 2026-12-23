local a, b, t = ...
print({ value = a[1] or b, n = a and (if t then 3 elseif b then b else a) or 1, a = a })
print({ [a] = b, d = b or Next(b) and "x y" or true or Next(t), Next(2) })
local x = a and (if t then b else a) or 1
print(x, x)
