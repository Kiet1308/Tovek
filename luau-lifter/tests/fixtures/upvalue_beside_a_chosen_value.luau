-- An upvalue nobody changes, beside a chosen value: some tests jump to the `return`
-- that has both. Compiled with `--binary -O2 -g0`.
local kept = make()
local function first(k)
	return kept, (a and (b or 0) and c or k and 0.5 or k)
end
local function second(k)
	return math.floor, (a and (b or 0) and c or k and 0.5 or k)
end
return first, second
