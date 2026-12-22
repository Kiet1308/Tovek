local f = ...
do
	local function g(p, q, ...)
	end
	local a, b, c = (g(1, 2, 3))
	print(a)
end
local big = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, f(7, 8, 9)}
if not (string.len("x") >= 1) then
	print("x")
elseif not (#tostring(f) >= 2) then
end
print(#big)
