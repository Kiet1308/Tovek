local function two(a)
	return a, 2
end
print(1, (true and two(5)))
print(2, (false or two(5)))
print(3, (if true then two(5) else 5))
print(4, (if nil then 5 else (two(5))))
print({ (true and two(6)) })
return (true and two(7))
