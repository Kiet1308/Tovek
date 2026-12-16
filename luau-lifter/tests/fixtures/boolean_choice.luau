return function(left, right, inspect)
    local tag = typeof(left)
    local isTable = tag == "table"
    local isFunction = tag == "function"
    return if not (isTable or isFunction) then
        left == right or left ~= left and right ~= right
    elseif tag == typeof(right) and inspect(left, right) then
        left == right
    else
        false
end
