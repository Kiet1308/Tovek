-- Small functions whose plans the checks have to accept, and refuse once one
-- thing in them is changed (engine/check/tests.rs). Compiled with -O1 -g1.
local M = {}
function M.order(f, g)
	local a = f()
	local b = g()
	return b, a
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
	f(g(1))
	f(g(2))
	f(g(3))
	f(g(4))
	f(g(5))
	f(g(6))
	f(g(7))
	f(g(8))
	f(g(9))
	f(g(10))
	f(g(11))
	f(g(12))
	f(g(13))
	f(g(14))
	f(g(15))
	f(g(16))
	f(g(17))
	f(g(18))
	f(g(19))
	f(g(20))
	f(g(21))
	f(g(22))
	f(g(23))
	f(g(24))
	f(g(25))
	f(g(26))
	f(g(27))
	f(g(28))
	f(g(29))
	f(g(30))
	f(g(31))
	f(g(32))
	f(g(33))
	f(g(34))
	f(g(35))
	f(g(36))
	f(g(37))
	f(g(38))
	f(g(39))
	f(g(40))
	f(g(41))
	f(g(42))
	f(g(43))
	f(g(44))
	f(g(45))
	f(g(46))
	f(g(47))
	f(g(48))
	f(g(49))
	f(g(50))
	f(g(51))
	f(g(52))
	f(g(53))
	f(g(54))
	f(g(55))
	f(g(56))
	f(g(57))
	f(g(58))
	f(g(59))
	f(g(60))
	f(g(61))
	f(g(62))
	f(g(63))
	f(g(64))
	f(g(65))
	f(g(66))
	f(g(67))
	f(g(68))
	f(g(69))
	f(g(70))
	f(g(71))
	f(g(72))
	f(g(73))
	f(g(74))
	f(g(75))
	f(g(76))
	f(g(77))
	f(g(78))
	f(g(79))
	f(g(80))
	f(g(81))
	f(g(82))
	f(g(83))
	f(g(84))
	f(g(85))
	f(g(86))
	f(g(87))
	f(g(88))
	f(g(89))
	f(g(90))
	f(g(91))
	f(g(92))
	f(g(93))
	f(g(94))
	f(g(95))
	f(g(96))
	f(g(97))
	f(g(98))
	f(g(99))
	f(g(100))
	f(g(101))
	f(g(102))
	f(g(103))
	f(g(104))
	f(g(105))
	f(g(106))
	f(g(107))
	f(g(108))
	f(g(109))
	f(g(110))
	f(g(111))
	f(g(112))
	f(g(113))
	f(g(114))
	f(g(115))
	f(g(116))
	f(g(117))
	f(g(118))
	f(g(119))
	f(g(120))
	f(g(121))
	f(g(122))
	f(g(123))
	f(g(124))
	f(g(125))
	f(g(126))
	f(g(127))
	f(g(128))
	f(g(129))
	f(g(130))
	f(g(131))
	f(g(132))
	f(g(133))
	f(g(134))
	f(g(135))
	f(g(136))
	f(g(137))
	f(g(138))
	f(g(139))
	f(g(140))
	f(g(141))
	f(g(142))
	f(g(143))
	f(g(144))
	f(g(145))
	f(g(146))
	f(g(147))
	f(g(148))
	f(g(149))
	f(g(150))
	f(g(151))
	f(g(152))
	f(g(153))
	f(g(154))
	f(g(155))
	f(g(156))
	f(g(157))
	f(g(158))
	f(g(159))
	f(g(160))
	f(g(161))
	f(g(162))
	f(g(163))
	f(g(164))
	f(g(165))
	f(g(166))
	f(g(167))
	f(g(168))
	f(g(169))
	f(g(170))
	f(g(171))
	f(g(172))
	f(g(173))
	f(g(174))
	f(g(175))
	f(g(176))
	f(g(177))
	f(g(178))
	f(g(179))
	f(g(180))
	f(g(181))
	f(g(182))
	f(g(183))
	f(g(184))
	f(g(185))
	f(g(186))
	f(g(187))
	f(g(188))
	f(g(189))
	f(g(190))
	f(g(191))
	f(g(192))
	f(g(193))
	f(g(194))
	f(g(195))
	f(g(196))
	f(g(197))
	f(g(198))
	f(g(199))
	f(g(200))
	f(g(201))
	f(g(202))
	f(g(203))
	f(g(204))
	f(g(205))
end
return M
