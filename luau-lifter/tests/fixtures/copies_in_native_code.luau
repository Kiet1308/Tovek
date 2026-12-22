--!native
-- Native code records from where to where a register is a variable, those of a
-- function that was copied into another as well.
return function(out: any, bar: any)
	local function fit(item: any, width: number, goal: any)
		local scale: number = out.scale(width)
		item.Size = scale
		item.Goal = goal
		return scale
	end
	fit(bar.Frame, out.width, { Color = out.color })
	fit(bar.Button, out.height, { Color = 1 })
end
