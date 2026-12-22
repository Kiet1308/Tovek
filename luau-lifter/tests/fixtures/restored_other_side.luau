-- What the compiler decides anew at each place it copies a function to.
local config = { volume = 1, muted = false }
local listeners = {}

-- Returned for nobody: the copy does not even load it.
local muted = false
local function setMuted(value)
	muted = value
	config.muted = muted
	listeners[#listeners + 1] = muted
	return muted
end

-- Too long to be copied where nothing is known of its argument.
local function copyOf(value)
	if typeof(value) ~= "table" then
		return value
	end
	local copy = {}
	for key, item in value do
		if typeof(item) == "table" then
			copy[key] = table.clone(item)
			copy[key].copied = true
		elseif typeof(item) == "string" then
			copy[key] = item:upper()
		else
			copy[key] = item
		end
	end
	return copy
end

local results = {}
local function record(a, b, expected)
	results[#results + 1] = `{typeof(a)} {typeof(b)} {tostring(expected)}`
	if #results > 100 then
		table.clear(results)
		results[1] = "cleared"
		results[2] = tostring(a)
		results[3] = tostring(b)
	end
	for index = 1, #results do
		results[index] = results[index]:gsub("  ", " ")
	end
end
local function check(a, b)
	record(copyOf(a), copyOf(b), true)
	record(copyOf(a), copyOf(b), false)
end

-- Gives nothing: nil where a value is asked for.
local function clear(list)
	for index in list do
		list[index] = nil
	end
end

local function run(state)
	setMuted(true)
	setMuted(state.muted)
	check(100, "text")
	check(state, nil)
	state.items = clear(state.items)
	print(state.items, muted, #listeners)
end

run({ items = { 1, 2 }, muted = false })
print(table.concat(results, "; "))
return setMuted, clear
