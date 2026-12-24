--!strict
-- `library_of_mine.luau`, but `find` and `count` are not the same.
local Shelf = {}
Shelf.__index = Shelf

local opened = 0

function Shelf.new(capacity: number)
	opened += 1
	return setmetatable({ books = {}, capacity = capacity, serial = opened }, Shelf)
end

function Shelf:put(title, author)
	if #self.books >= self.capacity then
		error("the shelf is full: " .. title)
	end
	local entry = { title = title, author = author, lent = false }
	table.insert(self.books, entry)
	return entry
end

function Shelf:find(wanted)
	for position, candidate in ipairs(self.books) do
		if candidate.title == wanted and not candidate.lent then
			return candidate, position
		end
	end
	return nil
end

function Shelf:remove(unwanted)
	local entry, position = self:find(unwanted)
	if entry then
		table.remove(self.books, position)
	end
	return entry ~= nil
end

-- Two with one body: only their names tell them apart.
function Shelf:lend(borrowed)
	local slip = self:find(borrowed)
	local before = slip.lent
	slip.lent = not before
	return slip, before
end

function Shelf:giveBack(returned)
	local record = self:find(returned)
	local wasLent = record.lent
	record.lent = not wasLent
	return record, wasLent
end

function Shelf:count(predicate)
	local matching = 0
	for _, volume in ipairs(self.books) do
		if predicate(volume) then
			matching += volume.copies or 1
		end
	end
	return matching
end

return Shelf
