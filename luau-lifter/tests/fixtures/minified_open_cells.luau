local function f(list,up,key) local open;local function grab(a) local o=open;if a then o=o or{};local c=o[key];if not c then c={[2]=up,[3]=key};o[key]=c end;return o,c end;return o,nil end;for i=1,#list do local o,c=grab(list[i]);open=o;list[i]=c end;local o,c=grab(up);open=o;return open,c end
return f
