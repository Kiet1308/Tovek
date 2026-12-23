local function drain(queue, limit)
	local done = 0
	local readers = {}
	while done < limit do
		local item = queue[done + 1]
		done += 1
		if item then
			readers[done] = function()
				return item
			end
			item = item + done
		end
	end
	return readers, done
end

local readers, done = drain({ 10, 20, 30 }, 4)
print(done, readers[1](), readers[2](), readers[3]())
