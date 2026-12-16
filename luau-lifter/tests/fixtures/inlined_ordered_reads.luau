local function square(t) return t.value * t.value + t.offset end local function sample(obj) local x = square(obj) return x end
local function property(t, key) return t[key] end local function lookup(obj) local x = property(obj, "a\000z\255") return x end
local function append(text, suffix) return text .. suffix end local function message(value, extra) local x = append(value, extra) return x end

local function manual(obj)
    return obj.value * obj.value + obj.offset
end

local function other(obj)
    return obj.value * obj.offset + obj.value
end

local function single(obj)
    local value = obj.value
    return value * value + obj.offset
end

return {
    square = square, sample = sample,
    property = property, lookup = lookup,
    append = append, message = message,
    manual = manual, other = other, single = single,
}
