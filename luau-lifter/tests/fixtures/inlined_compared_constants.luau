local table_ = {}
for i = 0, 64 do table_[i] = i * i end

local function encode(coder, probs, index, bit)
    local prob = probs[index]
    local bound = bit32.rshift(coder.range, 3) * prob
    if bit == 0 then
        coder.range = bound
        probs[index] = prob + bit32.rshift(64 - prob, 2)
    else
        coder.range = coder.range - bound
        coder.low = coder.low + bound
        probs[index] = prob - bit32.rshift(prob, 2)
    end
end

local function price(probs, index, bit)
    local prob = probs[index]
    if bit == 0 then
        return table_[prob]
    else
        return table_[64 - prob]
    end
end

local function apply(part, mode, amount)
    if mode == "open" then
        part.Position = part.Position + amount
        part.Moves = part.Moves + 1
    elseif mode == "closed" then
        part.Position = part.Position - amount
        part.Closed = part.Closed + 1
    else
        part.Mode = mode
        part.Position = amount
    end
end

return function(coder, probs, part, bit, mode)
    encode(coder, probs, 1, 0)
    encode(coder, probs, 2, 1)
    encode(coder, probs, bit + 1, bit)
    local total = price(probs, 1, 0) + price(probs, bit + 1, 1)
    apply(part, "open", total)
    apply(part, "closed", bit)
    apply(part, mode, 3)
    -- Written by hand: what encode(coder, probs, 3, 1) does.
    local prob = probs[3]
    local bound = bit32.rshift(coder.range, 3) * prob
    coder.range = coder.range - bound
    coder.low = coder.low + bound
    probs[3] = prob - bit32.rshift(prob, 2)
    return total
end
