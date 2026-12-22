-- Every table stands as it is printed: which entries share a line, where a
-- blank one is, and where a call goes on behind its last argument.
local drops, items = ...
local list = drops.with(4, {
	{
		Weight = 0.75,
		Value = drops.new({
			{ Weight = 1, Value = items.Currency("Diamonds"):SetAmount(250) },
			{ Weight = 0.3, Value = items.Currency("Diamonds"):SetAmount(750) },
		}),
	},
	{
		Weight = 1,
		Value = drops.new({
			{
				Weight = 1,
				Value = items.Currency("Coins"):SetAmount(250),
			},
			{
				Weight = 0.3,
				Value = items.Currency("Coins"):SetAmount(750),
			},
		}),
		Flag = "x",
	},

	{
		Weight = 2,
		Reward = items.Pet("Cat"),
	}, {
		Weight = 3,
		Reward = items.Pet("Dog"),
	},
})
local class = setmetatable({
	created = items.now(),
	list = list,
}, drops)

local data = { 60, 160, 400, 1000, 2200, 60, 160, 400, 1000, 2200 }
items.Service:Create(class, items.Info.new(0.3), { TintColor = items.fromRGB(255, 219, 201), Brightness = 0.5 }):Play()
return class, data
