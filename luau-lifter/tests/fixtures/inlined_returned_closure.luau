-- Each result is a fresh closure, even when called with the same arguments.
local function reader(source) local function get() return source end return get end local function run(input) local f = reader(input) return f() end
local function pair(left, right) local function get() return right, left end return get end local function both(a, b) local f = pair(a, b) return f, f() end
local function manual(input) local function get() return input end return get() end
local function counter(value)
    local function get() value += 1 return value end
    return get
end
return { reader=reader, run=run, pair=pair, both=both, manual=manual, counter=counter }
