local open class Component
	public name
	public parent
	public children
	public visible
	function __init(self, name)
		self.name = name
		self.children = {}
		self.visible = true
	end
	function add(self, child)
		child.parent = self
		table.insert(self.children, child)
		return self
	end
	function getPath(self)
		if self.parent then
			return self.parent:getPath() .. "/" .. self.name
		end
		return self.name
	end
	function measure(self)
		local width, height = 0, 0
		for _, child in self.children do
			if child.visible then
				local w, h = child:measure()
				width = math.max(width, w)
				height += h
			end
		end
		return width, height
	end
	function render(self, depth)
		depth = depth or 0
		print(string.rep("  ", depth) .. self:describe())
		for _, child in self.children do
			if child.visible then child:render(depth + 1) end
		end
	end
	function describe(self) return self.name end
end
local open class Label extends Component
	public text
	function __init(self, name, text)
		Component.__init(self, name)
		self.text = text
	end
	function measure(self) return #self.text * 8, 16 end
	function describe(self) return `{Component.describe(self)}: "{self.text}"` end
end
local class Button extends Label
	private _onClick
	private _clicks
	public enabled
	function __init(self, name, text, onClick)
		Label.__init(self, name, text)
		self._onClick = onClick
		self._clicks = 0
		self.enabled = true
	end
	function click(self)
		if not (self.enabled and self.visible) then return false end
		self._clicks += 1
		if self._onClick then self._onClick(self, self._clicks) end
		return true
	end
	function measure(self)
		local width, height = Label.measure(self)
		return width + 20, height + 10
	end
	function describe(self)
		return "[" .. Label.describe(self) .. "]" .. (if self.enabled then "" else " (off)")
	end
end
local root = Component("root")
local menu = Component("menu")
local play = Button("play", "Play now", function(button, clicks) print("clicked", button.name, clicks) end)
local quit = Button("quit", "Quit")
root:add(Label("title", "My Game")):add(menu)
menu:add(play):add(quit)
print(root:measure())
root:render()
print(play:click(), play:click(), quit:click())
quit.enabled = false
play.visible = false
print(quit:click(), play:click(), play:getPath())
menu:render(2)
print(root:measure())
