local function remember(label)
    local function read(extra)
        return label, extra
    end
    return read
end

local function counter(total)
    local function read()
        return total
    end
    local function add(amount)
        total += amount
        return total
    end
    local function reader()
        return function()
            return total
        end
    end
    return read, add, reader
end

local function independent(initial)
    local first
    do
        local n = initial
        first = function(amount)
            n += amount
            return n
        end
    end
    local n = initial
    local function second(amount)
        n += amount
        return n
    end
    return first, second, initial
end

return {remember = remember, counter = counter, independent = independent}
