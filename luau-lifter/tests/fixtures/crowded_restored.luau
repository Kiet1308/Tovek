-- The function is copied where it is called, and called again in the output: its
-- constants have registers there that they had not in the bytecode.
local f, t = ...

local function store(a, b, c, d)
	t.a = a
	t.b = b
	t.c = c
	t.d = d
end

local function outside(p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13, p14, p15, p16, p17, p18, p19, p20, p21, p22, p23, p24, p25, p26, p27, p28, p29, p30, p31, p32, p33, p34, p35, p36, p37, p38, p39, p40, p41, p42, p43, p44, p45, p46, p47, p48, p49, p50, p51, p52, p53, p54, p55, p56, p57, p58, p59, p60, p61, p62, p63, p64, p65, p66, p67, p68, p69, p70, p71, p72, p73, p74, p75, p76, p77, p78, p79, p80, p81, p82, p83, p84, p85, p86, p87, p88, p89, p90, p91, p92, p93, p94, p95, p96, p97, p98, p99, p100, p101, p102, p103, p104, p105, p106, p107, p108, p109, p110)
	do
		local a = f(p1)
		f(a, a)
	end
	store(1, 2, 3, (f(p1, p8, p15, p22, p29, p36, p43, p50, p57, p64, p71, p78, p85, p92, p99, p106, p3, p10, p17, p24, p31, p38, p45, p52, p59, p66, p73, p80, p87, p94, p101, p108, p5, p12, p19, p26, p33, p40, p47, p54, p61, p68, p75, p82, p89, p96, p103, p110, p7, p14, p21, p28, p35, p42, p49, p56, p63, p70, p77, p84, p91, p98, p105, p2, p9, p16, p23, p30, p37, p44, p51, p58, p65, p72, p79, p86, p93, p100, p107, p4, p11, p18, p25, p32, p39, p46, p53, p60, p67, p74, p81, p88, p95, p102, p109, p6, p13, p20, p27, p34, p41, p48, p55, p62, p69, p76, p83, p90, p97, p104, p1, p8, p15, p22, p29, p36, p43, p50, p57, p64, p71, p78, p85, p92, p99, p106, p3, p10, p17, p24, p31, p38, p45, p52, p59, p66, p73, p80, p87, p94)))
end

local function inside(p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13, p14, p15, p16, p17, p18, p19, p20, p21, p22, p23, p24, p25, p26, p27, p28, p29, p30, p31, p32, p33, p34, p35, p36, p37, p38, p39, p40, p41, p42, p43, p44, p45, p46, p47, p48, p49, p50, p51, p52, p53, p54, p55, p56, p57, p58, p59, p60, p61, p62, p63, p64, p65, p66, p67, p68, p69, p70, p71, p72, p73, p74, p75, p76, p77, p78, p79, p80, p81, p82, p83, p84, p85, p86, p87, p88, p89, p90, p91, p92, p93, p94, p95, p96, p97, p98, p99, p100, p101, p102, p103, p104, p105, p106, p107, p108, p109, p110)
	local function store(a, b, c, d)
		t.x = a
		t.y = b
		t.z = c
		t.w = d
	end
	do
		local a = f(p1)
		f(a, a)
	end
	store(1, 2, 3, (f(p1, p8, p15, p22, p29, p36, p43, p50, p57, p64, p71, p78, p85, p92, p99, p106, p3, p10, p17, p24, p31, p38, p45, p52, p59, p66, p73, p80, p87, p94, p101, p108, p5, p12, p19, p26, p33, p40, p47, p54, p61, p68, p75, p82, p89, p96, p103, p110, p7, p14, p21, p28, p35, p42, p49, p56, p63, p70, p77, p84, p91, p98, p105, p2, p9, p16, p23, p30, p37, p44, p51, p58, p65, p72, p79, p86, p93, p100, p107, p4, p11, p18, p25, p32, p39, p46, p53, p60, p67, p74, p81, p88, p95, p102, p109, p6, p13, p20, p27, p34, p41, p48, p55, p62, p69, p76, p83, p90, p97, p104, p1, p8, p15, p22, p29, p36, p43, p50, p57, p64, p71, p78, p85, p92, p99, p106, p3, p10, p17, p24, p31, p38, p45, p52, p59, p66, p73, p80, p87)))
end

local function above(p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13, p14, p15, p16, p17, p18, p19, p20, p21, p22, p23, p24, p25, p26, p27, p28, p29, p30, p31, p32, p33, p34, p35, p36, p37, p38, p39, p40, p41, p42, p43, p44, p45, p46, p47, p48, p49, p50, p51, p52, p53, p54, p55, p56, p57, p58, p59, p60, p61, p62, p63, p64, p65, p66, p67, p68, p69, p70, p71, p72, p73, p74, p75, p76, p77, p78, p79, p80, p81, p82, p83, p84, p85, p86, p87, p88, p89, p90, p91, p92, p93, p94, p95, p96, p97, p98, p99, p100, p101, p102, p103, p104, p105, p106, p107, p108, p109, p110)
	do
		local a = f(p1)
		f(a, a)
	end
	local b
	if f(p1, p8, p15, p22, p29, p36, p43, p50, p57, p64, p71, p78, p85, p92, p99, p106, p3, p10, p17, p24, p31, p38, p45, p52, p59, p66, p73, p80, p87, p94, p101, p108, p5, p12, p19, p26, p33, p40, p47, p54, p61, p68, p75, p82, p89, p96, p103, p110, p7, p14, p21, p28, p35, p42, p49, p56, p63, p70, p77, p84, p91, p98, p105, p2, p9, p16, p23, p30, p37, p44, p51, p58, p65, p72, p79, p86, p93, p100, p107, p4, p11, p18, p25, p32, p39, p46, p53, p60, p67, p74, p81, p88, p95, p102, p109, p6, p13, p20, p27, p34, p41, p48, p55, p62, p69, p76, p83, p90, p97, p104, p1, p8, p15, p22, p29, p36, p43, p50, p57, p64, p71, p78, p85, p92, p99, p106, p3, p10, p17, p24, p31, p38, p45, p52, p59, p66, p73, p80, p87, p94, p101, p108, p5) then
		b = p2.x
	else
		b = p3
		f(p1)
	end
	f(b, b)
end

return { outside, inside, above }
