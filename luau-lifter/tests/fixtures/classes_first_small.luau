-- A class whose shape reads as one of the later form, too, and is stored in before functions inside others take it. Compiled with luau 736.
local function show(value) end

open class Sum
	public left
	function __add(self, other)
		return self
	end
end

show(pcall(function()
	print(0.5, function()
		print(function()
			return Sum.new()
		end)
	end)
end))
