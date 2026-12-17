local function amount(entry)
    if not entry then return 0 end
    if entry.kind == "amount" then
        return entry.value or tonumber(entry.text) or 0
    end
    return 0
end

return function(list, start)
    local total, last = 0, 0
    for _, item in list do
        if item.mode == "add" then
            total += math.abs(amount(item.payload))
        elseif item.mode == "clear" then
            last = 0
        elseif item.mode == "replace" then
            last = amount(item.payload)
        elseif item.mode == "written" then
            local payload = item.payload
            last = payload and payload.kind == "amount"
                and (payload.value or (tonumber(payload.text) or 0)) or 0
        elseif item.mode == "negative" then
            local payload = item.payload
            last = payload and payload.kind == "amount"
                and (payload.value or (tonumber(payload.text) or -0.0)) or 0
        end
    end
    return total, last, start or 0
end
