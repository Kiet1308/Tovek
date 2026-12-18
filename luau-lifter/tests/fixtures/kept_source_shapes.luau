local Document = require(script.Document)
local production = require(script.Production)

-- A local declared above its function, as mutual recursion needs.
local formatValue
local function inspect(value)
	return formatValue(value, 0)
end
function formatValue(value, depth)
	if type(value) == "table" and depth < 3 then
		return inspect(value[1])
	end
	return tostring(value)
end

-- Entries made by method calls between the stores.
local function documents()
	local docs = {}
	do
		local doc = Document.new("First")
		doc:add_section("Intro", 1)
		doc:add_section("Body", 2)
		docs[1] = doc
	end
	do
		local doc = Document.new("Second")
		doc:add_section("Summary", 1)
		docs[2] = doc
	end
	return docs
end

-- A debug switch the source can turn on: its code stays.
local verbose = false
if production.enabled() then
	verbose = false
end
local debug_log
if verbose then
	function debug_log(...)
		warn("[Pathfinder] [DBG]", ...)
	end
else
	function debug_log() end
end

return inspect, documents, debug_log
