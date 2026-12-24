-- One function of `library_of_mine.luau`, in a script of its own.
local Pile = {}

function Pile:find(name)
	for index, value in ipairs(self.books) do
		if value.title == name then
			return value, index
		end
	end
	return nil
end

function Pile:put(what, where)
	self.last = { what, where }
	print("put", what, "on", where, #self.last)
end

return Pile
