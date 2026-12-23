local function make()
	local function get()
		return 1
	end
	local function change()
		get = function()
			return 2, 3
		end
	end
	change()
	print((get()))
	return { (get()) }
end
print(#make())
