local limits = require(script.Limits)

local function report(player, limit)
	if not limits.pass(limit, player) then
		warn(
			`rate limit exceeded for [{player.Name} -> server] on event {limit.name}, which is more than it may be: `
				.. limits.describe(limit)
		)
		return
	end
	print(
		player:format(1, 2)
			.. limits.describe(limit)
	)
end

return report
