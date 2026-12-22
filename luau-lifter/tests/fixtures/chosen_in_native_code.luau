--!native
-- Native code records from where to where a register is a variable, but no
-- name. Both the value an inner test chooses and the one the outer test
-- chooses are in the register of `text`, and only the outer one is a value of it.
return function(seconds: number, short: boolean?)
	local days = math.floor(seconds / 86400)
	local hours = math.floor(seconds / 3600)
	local text = ""
	if short then
		if days >= 1 then
			text = days .. "d"
		elseif hours >= 1 then
			text = hours .. "h"
		else
			text = seconds .. "s"
		end
	else
		if days >= 1 then
			text = days .. (if days > 1 then " days" else " day")
		else
			text = seconds .. (if seconds > 1 then " seconds" else " second")
		end
	end
	return text
end
