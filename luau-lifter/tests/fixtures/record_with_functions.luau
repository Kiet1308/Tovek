return {
	Name = "kick",
	Aliases = { "boot" },
	Group = "Admin",
	Run = function(context, player)
		player:Kick(context.reason)
		return "Kicked."
	end,
	Check = function(context)
		return context.reason ~= nil
	end,
}
