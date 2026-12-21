local function tail(...) return ... end
local list = {[true] = math.clamp(-0, -4, 4), [1.5] = ([[long
string]]):sub(3, 3), {0.5, "x y"}, (tail(1, 2)), math.pi, -2.5, tail(1, 0)}
report(list)
local text = "kept"
report(text)
text = text:sub(2, 3)
report(text)
