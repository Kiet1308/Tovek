-- Small functions whose plans the checks have to accept, and refuse once one
-- thing in them is changed (engine/check/tests.rs). Compiled with -O1 -g1.
local M = {}
function M.order(f, g)
	local a = f()
	local b = g()
	return b, a
end
function M.twice(f)
	local a = f()
	return a, a
end
function M.dropped(f)
	f(1)
	f(2)
end
function M.turn(f)
	local last = nil
	while f() do
		last = f(last)
	end
	return last
end
function M.snapshot(f)
	local x = f()
	while f(x) do
		local old = x
		x = f()
		f(old)
	end
end
function M.outside(f)
	local x = f()
	local old = x
	while f(old) do
		x = f(x)
	end
	return x
end
function M.mixed(f)
	local kept = f()
	while f(kept) do
		local new = f()
		f(new, new)
	end
end
function M.taken(f)
	local a = f()
	f(function()
		return a
	end)
	local b = f()
	return b, b
end
function M.cell(f)
	for i = 1, 3 do
		local n = f(i)
		f(function()
			n += 1
		end)
		f(n)
	end
end
function M.shared(f)
	local n = 0
	f(function()
		n += 1
	end)
	local old = n
	f()
	return old, n
end
function M.leaving(a, f)
	while f() do
		if f(1) then
			a = 5
			f(2)
			return a
		end
		if f(3) then
			f(function()
				a += 1
			end)
			return
		end
	end
end
function M.pick(a, b, c)
	local v = if a then b else c
	return v, v
end
function M.both(a, b, c)
	if a and b then
		c()
	end
end
function M.arms(a, b, c)
	if a then
		b()
	else
		c()
	end
	a()
end
function M.leave(a, b, c)
	for _, v in a do
		if v then
			break
		end
		b(v)
	end
	c()
end
function M.lasting(a, b)
	while a() do
		b()
	end
	a(b)
end
function M.fields(f, g)
	return { ["a b"] = f(), ["c d"] = g() }
end
function M.open(f)
	local t = { f() }
	t.x = 1
	return t
end
function M.swap(a, b, f)
	a, b = b, a
	f(a, b)
end
function M.grown(t, f, g)
	t[f()] += g()
end
function M.scope(f)
	local a = f()
	f()
	return a, a
end
function M.eager(a, f)
	local b = f()
	local c = a and b
	return c, c
end
function M.lazy(a, f, g)
	local v = f()
	if a then
		g(v)
	end
end
function M.once(f)
	local t = {}
	for i = 1, 3 do
		f(t)
	end
end
function M.returned(a, b, f)
	if a then
		b = f()
	end
	return b
end
function M.many(f, g)
	f(g(1), 1)
	f(g(2), 1)
	f(g(3), 1)
	f(g(4), 1)
	f(g(5), 1)
	f(g(6), 1)
	f(g(7), 1)
	f(g(8), 1)
	f(g(9), 1)
	f(g(10), 1)
	f(g(11), 1)
	f(g(12), 1)
	f(g(13), 1)
	f(g(14), 1)
	f(g(15), 1)
	f(g(16), 1)
	f(g(17), 1)
	f(g(18), 1)
	f(g(19), 1)
	f(g(20), 1)
	f(g(21), 1)
	f(g(22), 1)
	f(g(23), 1)
	f(g(24), 1)
	f(g(25), 1)
	f(g(26), 1)
	f(g(27), 1)
	f(g(28), 1)
	f(g(29), 1)
	f(g(30), 1)
	f(g(31), 1)
	f(g(32), 1)
	f(g(33), 1)
	f(g(34), 1)
	f(g(35), 1)
	f(g(36), 1)
	f(g(37), 1)
	f(g(38), 1)
	f(g(39), 1)
	f(g(40), 1)
	f(g(41), 1)
	f(g(42), 1)
	f(g(43), 1)
	f(g(44), 1)
	f(g(45), 1)
	f(g(46), 1)
	f(g(47), 1)
	f(g(48), 1)
	f(g(49), 1)
	f(g(50), 1)
	f(g(51), 1)
	f(g(52), 1)
	f(g(53), 1)
	f(g(54), 1)
	f(g(55), 1)
	f(g(56), 1)
	f(g(57), 1)
	f(g(58), 1)
	f(g(59), 1)
	f(g(60), 1)
	f(g(61), 1)
	f(g(62), 1)
	f(g(63), 1)
	f(g(64), 1)
	f(g(65), 1)
	f(g(66), 1)
	f(g(67), 1)
	f(g(68), 1)
	f(g(69), 1)
	f(g(70), 1)
	f(g(71), 1)
	f(g(72), 1)
	f(g(73), 1)
	f(g(74), 1)
	f(g(75), 1)
	f(g(76), 1)
	f(g(77), 1)
	f(g(78), 1)
	f(g(79), 1)
	f(g(80), 1)
	f(g(81), 1)
	f(g(82), 1)
	f(g(83), 1)
	f(g(84), 1)
	f(g(85), 1)
	f(g(86), 1)
	f(g(87), 1)
	f(g(88), 1)
	f(g(89), 1)
	f(g(90), 1)
	f(g(91), 1)
	f(g(92), 1)
	f(g(93), 1)
	f(g(94), 1)
	f(g(95), 1)
	f(g(96), 1)
	f(g(97), 1)
	f(g(98), 1)
	f(g(99), 1)
	f(g(100), 1)
	f(g(101), 1)
	f(g(102), 1)
	f(g(103), 1)
	f(g(104), 1)
	f(g(105), 1)
	f(g(106), 1)
	f(g(107), 1)
	f(g(108), 1)
	f(g(109), 1)
	f(g(110), 1)
	f(g(111), 1)
	f(g(112), 1)
	f(g(113), 1)
	f(g(114), 1)
	f(g(115), 1)
	f(g(116), 1)
	f(g(117), 1)
	f(g(118), 1)
	f(g(119), 1)
	f(g(120), 1)
	f(g(121), 1)
	f(g(122), 1)
	f(g(123), 1)
	f(g(124), 1)
	f(g(125), 1)
	f(g(126), 1)
	f(g(127), 1)
	f(g(128), 1)
	f(g(129), 1)
	f(g(130), 1)
	f(g(131), 1)
	f(g(132), 1)
	f(g(133), 1)
	f(g(134), 1)
	f(g(135), 1)
	f(g(136), 1)
	f(g(137), 1)
	f(g(138), 1)
	f(g(139), 1)
	f(g(140), 1)
	f(g(141), 1)
	f(g(142), 1)
	f(g(143), 1)
	f(g(144), 1)
	f(g(145), 1)
	f(g(146), 1)
	f(g(147), 1)
	f(g(148), 1)
	f(g(149), 1)
	f(g(150), 1)
	f(g(151), 1)
	f(g(152), 1)
	f(g(153), 1)
	f(g(154), 1)
	f(g(155), 1)
	f(g(156), 1)
	f(g(157), 1)
	f(g(158), 1)
	f(g(159), 1)
	f(g(160), 1)
	f(g(161), 1)
	f(g(162), 1)
	f(g(163), 1)
	f(g(164), 1)
	f(g(165), 1)
	f(g(166), 1)
	f(g(167), 1)
	f(g(168), 1)
	f(g(169), 1)
	f(g(170), 1)
	f(g(171), 1)
	f(g(172), 1)
	f(g(173), 1)
	f(g(174), 1)
	f(g(175), 1)
	f(g(176), 1)
	f(g(177), 1)
	f(g(178), 1)
	f(g(179), 1)
	f(g(180), 1)
	f(g(181), 1)
	f(g(182), 1)
	f(g(183), 1)
	f(g(184), 1)
	f(g(185), 1)
	f(g(186), 1)
	f(g(187), 1)
	f(g(188), 1)
	f(g(189), 1)
	f(g(190), 1)
	f(g(191), 1)
	f(g(192), 1)
	f(g(193), 1)
	f(g(194), 1)
	f(g(195), 1)
	f(g(196), 1)
	f(g(197), 1)
	f(g(198), 1)
	f(g(199), 1)
	f(g(200), 1)
	f(g(201), 1)
	f(g(202), 1)
	f(g(203), 1)
	f(g(204), 1)
	f(g(205), 1)
end
function M.lesser(f, b)
	local a = f()
	return if a < b then 1 else a
end
function M.listed(f)
	local t = { f(1), (f(2)) }
	f(t)
	return t
end
return M
