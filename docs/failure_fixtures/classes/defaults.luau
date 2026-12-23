class Config
	public width
	public height
	public title
end
local c = Config.new { width = 1, extra = true }
print(c.width, c.height, c.title)
c.title = "t"
print(c.title)
print((pcall(function() return c.extra end)))
print((pcall(function() c.extra = 1 end)))
print((pcall(Config)))
print((pcall(Config, 1, 2)))
print((pcall(function() return Config.new {} end)))
local t = { width = 5, height = 6 }
local d = Config.new(t)
print(d.width, d.height, d.title)
print(Config.new({ width = 7 }).width, Config.new { 1, 2, width = 8 }.width)
