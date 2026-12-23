print(pcall(function()
	repeat
		do
			break
		end
		local function never(value)
			print(value)
			return value
		end
	until done()
end))
