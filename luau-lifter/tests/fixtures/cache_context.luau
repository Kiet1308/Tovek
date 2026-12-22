local module = { count = 0 }

function module.Read(value)
    return module.count, value.Value
end

function module.Write(value, replacement)
    module.count += 1
    value.Value = replacement
end

return module
