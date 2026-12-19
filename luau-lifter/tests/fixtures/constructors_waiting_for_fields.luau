-- The compiler makes a table of named fields at once and stores what it
-- computes afterwards: none of that is a statement of the source.
local React = require(script.React)
local Toolbar = require(script.Toolbar)
local createElement = React.createElement
local module = {}

function module.skins(price, tick)
	return {
		kind = "skins",
		list = {
			default = { price = 0, skin = "none" },
			["red_skirt"] = { price = price(1), skin = "red" },
			["blue_skirt"] = { price = price(2), skin = "blue", since = tick() },
		},
		total = price(3),
	}
end

function module.log(props, showToolbar)
	local height = if showToolbar then 24 else 0
	return createElement("Frame", { Size = height }, {
		Layout = createElement("UIListLayout", { Order = "Layout" }),
		Toolbar = if showToolbar then createElement(Toolbar, {
			Order = 1,
			Logs = props.Logs or {},
			Clear = props.OnClear,
		}) else nil,
		Empty = createElement("Frame", { Order = 2, Offset = -height }),
	})
end

function module.fetch(http, url)
	local async = http:RequestAsync({
		Url = url.url,
		Method = url.method,
		Compress = if url.options and url.options.decompress == false
			then Enum.HttpCompression.None
			else Enum.HttpCompression.Gzip,
	})
	return { ok = async.Success, body = async.Body or "" }
end

function module.feedback(state, isActive)
	return createElement("Frame", { Size = 1 }, {
		Check = not state.rejected and createElement("TextLabel", { Text = "yes" }),
		Rejection = state.rejected and createElement("TextLabel", {
			Text = if isActive() then "no" else "off",
			Position = state.binding:map(function(value)
				return value * state.scale
			end),
		}),
		Note = state.note or createElement("TextLabel", { Text = isActive() }),
		Last = createElement("Folder"),
	})
end

-- `best` is nil and `score` is 0 in the source: nothing waits for them.
function module.session(read, save)
	local session = { score = 0, best = nil, name = read("name") }
	local best = read("best")
	save(session)
	session.best = best
	return session
end

return module
