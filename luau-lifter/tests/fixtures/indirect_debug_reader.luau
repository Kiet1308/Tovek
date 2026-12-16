local function make(provider, fallback)
    local function lookup(data)
        if type(data) == "table" then
            local key = data.Primary or data.Secondary
            if key then
                return provider:fetch(key)
            end
        end
        return nil
    end
    local function handler(data)
        return function(sink)
            local chosen = fallback or lookup(data)
            sink(chosen)
        end
    end
    return lookup, handler, function() return debug.info(3, "s") end
end

return make
