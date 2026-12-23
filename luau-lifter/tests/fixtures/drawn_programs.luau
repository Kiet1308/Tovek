-- What scripts/grammar_fuzz.py found.
-- luau-compile --binary -O1 -g1
local drawn = {}

-- A closure stores anything in `count` and `last`: comparing `count` with
-- itself may raise, and `last` is no boolean.
function drawn.stored_by_a_closure(value)
	local count, last = 1, false
	local function set(new)
		count = new
		last = new
	end
	set(value)
	local _, _ = nil, count <= count
	return set, last and true, not not last, count + 1
end

-- A table in the condition of a loop.
function drawn.table_in_a_condition(ask, more)
	while ask({ x = 1, more() }) do
		more(1)
	end
end

-- The entry behind the item is one of the table though the hash part had its
-- size without it.
function drawn.entry_behind_an_item(key, given)
	return { k = given or { [key] = false, y = false, z = 1, 1e3, k = -1 } }
end

-- A text is no key that can raise.
function drawn.text_for_a_key(list, value, unknown)
	return { [tostring(value)] = Object, (unknown.a and nil or nil), list() }
end

-- Loops of one turn: Luau sends the `break` of the inner one to where that of the
-- outer one goes, and nothing stands between them.
function drawn.breaks_in_a_row(use)
	for item = 1, 2 do
		repeat
			local count = nil
			use(function()
				count = item
			end)
			break
		until use()
		break
	end
	use(1)
end

-- The `return` goes where the function ends, but no `continue` does.
function drawn.return_in_a_repeat(ask)
	repeat
		if ask(1) then
			ask(2)
			return
		end
		local more = ask(3)
	until ask(4)
end

-- `half` is no 0.5 and `only` may give several results once the handler ran.
local half = 0.5
local only = function(x)
	return x
end
function drawn.handler(new)
	half = new
	only = new
end
function drawn.stored_by_the_handler(use)
	use((only(half ^ 2)))
end

print(drawn)
