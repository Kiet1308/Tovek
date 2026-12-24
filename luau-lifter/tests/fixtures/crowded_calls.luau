-- With more than 128 registers taken Luau leaves the calls where they are: they
-- do not tell that it copies no function at all.
local made, kept = {}, {}
local tag = tostring(#{1, 2, 3} + 7)
local function bind(p)
	return function() return p end
end
for i = 1, 2 do
	made[i] = bind(tag)
	kept[i] = function() return tag end
end
local function power(x) return (-x) ^ 1.5 end
local function run(a)
	record(power(a))
	local p0, p1, p2, p3, p4, p5, p6, p7, p8, p9 = f(0), f(1), f(2), f(3), f(4), f(5), f(6), f(7), f(8), f(9)
	local p10, p11, p12, p13, p14, p15, p16, p17, p18, p19 = f(10), f(11), f(12), f(13), f(14), f(15), f(16), f(17), f(18), f(19)
	local p20, p21, p22, p23, p24, p25, p26, p27, p28, p29 = f(20), f(21), f(22), f(23), f(24), f(25), f(26), f(27), f(28), f(29)
	local p30, p31, p32, p33, p34, p35, p36, p37, p38, p39 = f(30), f(31), f(32), f(33), f(34), f(35), f(36), f(37), f(38), f(39)
	local p40, p41, p42, p43, p44, p45, p46, p47, p48, p49 = f(40), f(41), f(42), f(43), f(44), f(45), f(46), f(47), f(48), f(49)
	local p50, p51, p52, p53, p54, p55, p56, p57, p58, p59 = f(50), f(51), f(52), f(53), f(54), f(55), f(56), f(57), f(58), f(59)
	local p60, p61, p62, p63, p64, p65, p66, p67, p68, p69 = f(60), f(61), f(62), f(63), f(64), f(65), f(66), f(67), f(68), f(69)
	local p70, p71, p72, p73, p74, p75, p76, p77, p78, p79 = f(70), f(71), f(72), f(73), f(74), f(75), f(76), f(77), f(78), f(79)
	local p80, p81, p82, p83, p84, p85, p86, p87, p88, p89 = f(80), f(81), f(82), f(83), f(84), f(85), f(86), f(87), f(88), f(89)
	local p90, p91, p92, p93, p94, p95, p96, p97, p98, p99 = f(90), f(91), f(92), f(93), f(94), f(95), f(96), f(97), f(98), f(99)
	local p100, p101, p102, p103, p104, p105, p106, p107, p108, p109 = f(100), f(101), f(102), f(103), f(104), f(105), f(106), f(107), f(108), f(109)
	local p110, p111, p112, p113, p114, p115, p116, p117, p118, p119 = f(110), f(111), f(112), f(113), f(114), f(115), f(116), f(117), f(118), f(119)
	local p120, p121, p122, p123, p124, p125, p126, p127, p128, p129 = f(120), f(121), f(122), f(123), f(124), f(125), f(126), f(127), f(128), f(129)
	local p130, p131, p132, p133, p134, p135, p136, p137, p138, p139 = f(130), f(131), f(132), f(133), f(134), f(135), f(136), f(137), f(138), f(139)
	local p140, p141, p142, p143, p144, p145, p146, p147, p148, p149 = f(140), f(141), f(142), f(143), f(144), f(145), f(146), f(147), f(148), f(149)
	record(p0, p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13, p14, p15, p16, p17, p18, p19, p20, p21, p22, p23, p24, p25, p26, p27, p28, p29, p30, p31, p32, p33, p34, p35, p36, p37, p38, p39, p40, p41, p42, p43, p44, p45, p46, p47, p48, p49)
	record(p50, p51, p52, p53, p54, p55, p56, p57, p58, p59, p60, p61, p62, p63, p64, p65, p66, p67, p68, p69, p70, p71, p72, p73, p74, p75, p76, p77, p78, p79, p80, p81, p82, p83, p84, p85, p86, p87, p88, p89, p90, p91, p92, p93, p94, p95, p96, p97, p98, p99)
	record(p100, p101, p102, p103, p104, p105, p106, p107, p108, p109, p110, p111, p112, p113, p114, p115, p116, p117, p118, p119, p120, p121, p122, p123, p124, p125, p126, p127, p128, p129, p130, p131, p132, p133, p134, p135, p136, p137, p138, p139, p140, p141, p142, p143, p144, p145, p146, p147, p148, p149)
	record(power(p1), power(p2), power(p3), power(p4), power(p5), power(p6))
end
record(made[1] == made[2], kept[1] == kept[2])
return run
