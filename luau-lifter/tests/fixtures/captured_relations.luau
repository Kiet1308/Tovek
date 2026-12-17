local function compare(bound)
    return function(value)
        return #value > bound, #value >= bound, bound < #value, bound <= #value
    end
end

local function test(bound)
    return function(item)
        local value = item and item:get()
        return if typeof(value) == "table" and #value > bound
            then `over {bound}`
            else nil
    end
end

local function changing(bound)
    local function set(value)
        bound = value
    end
    local function check(value)
        if -value > bound then return "greater" end
        if -value >= bound then return "equal" end
        return "other"
    end
    return check, set
end

return { compare = compare, test = test, changing = changing }
