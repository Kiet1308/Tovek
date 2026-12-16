local function wrap(callback)
    local count = 0
    return function(active, ...)
        if not active then
            return nil, count
        end
        count += 1
        local first, second = callback(...)
        return second, first, count
    end
end

return wrap
