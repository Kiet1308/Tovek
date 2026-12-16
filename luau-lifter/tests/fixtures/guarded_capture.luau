local function make(owner, tag)
    local function prepare(key, token)
        if owner[tag][key] ~= token then
            return nil
        end
        local item = owner:build(key)
        if owner[tag][key] ~= token then
            return nil
        end
        return item
    end

    local function schedule(key, token)
        return function()
            local result = prepare(key, token)
            if not result then
                return false
            end
            owner:use(result)
            return true
        end
    end

    return prepare, schedule
end

return make
