local function entry(name, key)
	return { Name = name, Item = Items[key] }
end
local function hidden(item)
end

-- `hidden` gives nil and is gone; what made its argument still runs, between
-- the first sixteen items and the rest.
return {
	nil, nil, nil, nil, nil, nil, nil, nil, nil, nil, nil, nil, nil, nil, nil,
	entry("a"),
	hidden(entry("b")),
	rest("c"),
}
