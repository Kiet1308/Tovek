-- A helper with a loop before more code, inlined at -O2: its `return` leaves
-- the loop past that code, whatever it is.
local A = { { id = 1, n = "a1" }, { id = 4, n = "a4" } }
local B = { { id = 2, n = "b2" }, { id = 5, n = "b5" } }

local function inBoth(id)
	for _, s in A do
		if s.id == id then
			return s
		end
	end
	for _, s in B do
		if s.id == id then
			return s
		end
	end
	return nil
end

local function whileFirst(id)
	local i = 1
	while i < 3 do
		local e = A[i]
		if e.id == id then
			return e
		end
		i += 1
	end
	for _, s in B do
		if s.id == id then
			return s
		end
	end
	return nil
end

local function position(id)
	for i = 1, #A do
		if A[i].id == id then
			return i
		end
	end
	for j, s in B do
		if s.id == id then
			return j
		end
	end
	return nil
end

local function useBoth(id, flag)
	local s = inBoth(id)
	if flag and s then
		print("both", s.n)
	end
	return s and s.n
end

local function useWhile(id, flag)
	local s = whileFirst(id)
	if flag and s then
		print("while", s.n)
	end
	return s and s.n
end

local function usePositions(list)
	for _, id in list do
		local s = position(id)
		if not s then
			continue
		end
		print("at", id, s)
	end
end

local function useArms(id, flag)
	local s
	if flag then
		s = inBoth(id)
	else
		s = inBoth(id + 1)
	end
	return s and s.n
end

for id = 1, 6 do
	print(id, useBoth(id, true), useWhile(id, true), useArms(id, true), useArms(id, false))
end
usePositions({ 3, 1, 2, 5 })
