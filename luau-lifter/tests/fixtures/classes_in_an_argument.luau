local Base = ...
local function run(part, call)
	call(function()
		local part = tostring(1)
		class Derived extends Base
			public x
		end
		print(part)
		return Derived
	end, part.Name)
end
run({ Name = "outer" }, function(make, name)
	print(make(), name)
end)
