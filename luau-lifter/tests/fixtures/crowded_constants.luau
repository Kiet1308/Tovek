-- Constants that decide nothing are not written: `"a" and f() and p` is `f() and p`, and
-- takes one register more than its bytecode had, which is the last one here.
-- `luau-compile --binary -O0 -g0 --fflags=false`.

local f, t = ...

local function chain(p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13, p14, p15, p16, p17, p18, p19, p20, p21, p22, p23, p24, p25, p26, p27, p28, p29, p30, p31, p32, p33, p34, p35, p36, p37, p38, p39, p40, p41, p42, p43, p44, p45, p46, p47, p48, p49, p50, p51, p52, p53, p54, p55, p56, p57, p58, p59, p60, p61, p62, p63, p64, p65, p66, p67, p68, p69, p70, p71, p72, p73, p74, p75, p76, p77, p78, p79, p80, p81, p82, p83, p84, p85, p86, p87, p88, p89, p90, p91, p92, p93, p94, p95, p96, p97, p98, p99, p100, p101, p102, p103, p104, p105, p106, p107, p108, p109, p110, p111, p112, p113, p114, p115, p116, p117, p118, p119, p120, p121, p122, p123, p124, p125, p126, p127, p128, p129, p130, p131, p132, p133, p134, p135, p136, p137, p138, p139, p140, p141, p142, p143, p144, p145, p146, p147, p148, p149, p150)
	do
		local a = f(p2)
		f(a, a)
	end
	t.x = #p5[("a" and f(p1, p8, p15, p22, p29, p36, p43, p50, p57, p64, p71, p78, p85, p92, p99, p106, p113, p120, p127, p134, p141, p148, p5, p12, p19, p26, p33, p40, p47, p54, p61, p68, p75, p82, p89, p96, p103, p110, p117, p124, p131, p138, p145, p2, p9, p16, p23, p30, p37, p44, p51, p58, p65, p72, p79, p86, p93, p100, p107, p114, p121, p128, p135, p142, p149, p6, p13, p20, p27, p34, p41, p48, p55, p62, p69, p76, p83, p90, p97, p104, p111, p118, p125, p132, p139, p146, p3, p10, p17, p24, p31, p38, p45, p52, p59, p66, p73, p80, p87, p94, p101)) and p7]
end

local function denied(p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13, p14, p15, p16, p17, p18, p19, p20, p21, p22, p23, p24, p25, p26, p27, p28, p29, p30, p31, p32, p33, p34, p35, p36, p37, p38, p39, p40, p41, p42, p43, p44, p45, p46, p47, p48, p49, p50, p51, p52, p53, p54, p55, p56, p57, p58, p59, p60, p61, p62, p63, p64, p65, p66, p67, p68, p69, p70, p71, p72, p73, p74, p75, p76, p77, p78, p79, p80, p81, p82, p83, p84, p85, p86, p87, p88, p89, p90, p91, p92, p93, p94, p95, p96, p97, p98, p99, p100, p101, p102, p103, p104, p105, p106, p107, p108, p109, p110, p111, p112, p113, p114, p115, p116, p117, p118, p119, p120, p121, p122, p123, p124, p125, p126, p127, p128, p129, p130, p131, p132, p133, p134, p135, p136, p137, p138, p139, p140, p141, p142, p143, p144, p145, p146, p147, p148, p149, p150)
	do
		local a = f(p2)
		f(a, a)
	end
	t.x = (if f(p1, p8, p15, p22, p29, p36, p43, p50, p57, p64, p71, p78, p85, p92, p99, p106, p113, p120, p127, p134, p141, p148, p5, p12, p19, p26, p33, p40, p47, p54, p61, p68, p75, p82, p89, p96, p103, p110, p117, p124, p131, p138, p145, p2, p9, p16, p23, p30, p37, p44, p51, p58, p65, p72, p79, p86, p93, p100, p107, p114, p121, p128, p135, p142, p149, p6, p13, p20, p27, p34, p41, p48, p55, p62, p69, p76, p83, p90, p97, p104, p111, p118, p125, p132, p139, p146, p3, p10, p17, p24, p31, p38, p45, p52, p59, p66, p73, p80, p87, p94, p101) then p3 else (2 and true))
end

return { chain, denied }
