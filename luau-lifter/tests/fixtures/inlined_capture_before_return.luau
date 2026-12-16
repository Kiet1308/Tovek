-- The first returned value must be read after the restored call writes x.
return function(test, base)
    local x = 1
    local pick = function()
        x = 2
        if test then
            return base + 3
        else
            return base + 4
        end
    end

    local result = pick()
    return x, result
end
