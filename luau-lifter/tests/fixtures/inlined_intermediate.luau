local function label(text)
    return text .. "!"
end
local function display(record)
    local title = label(record.name)
    return title
end
local function raw(record)
    return record.name .. "!"
end
local function separate(record)
    local text = record.name
    return text .. "!"
end
local function score(amount, bonus)
    local adjusted = amount * 3
    return (adjusted + 5) * 2 + bonus
end
local function compute(first, second)
    local total = score(second, first)
    return total
end
local function explicit(first, second)
    local adjusted = second * 3
    return (adjusted + 5) * 2 + first
end
local function direct(first, second)
    return (second * 3 + 5) * 2 + first
end
return {
    label = label, display = display, raw = raw, separate = separate,
    score = score, compute = compute, explicit = explicit, direct = direct,
}
