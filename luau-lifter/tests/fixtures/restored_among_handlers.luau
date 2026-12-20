-- The function handed to `Opened:Connect` sits in the register `hide` gets
-- later, and starts with a copy of `show` as the last handler has it.
local panel, button, names = script.Panel, script.Button, require(script.Names)
local busy = false

local function show(on)
	busy = on
	button.Text = on and "Wait" or names.Text
	button.Color = on and names.Off or names.On
end

panel.Opened:Connect(function(data)
	show(false)
	if data then
		print(data)
	end
end)

local title, frame = panel.Title, panel.Frame

local function hide()
	frame.Visible = false
	button.Visible = true
end

button.Pressed:Connect(function()
	if busy then
		return
	end
	hide()
	show(true)
	title.Text = "Busy"
end)

panel.Closed:Connect(function()
	hide()
	show(false)
end)

-- What `paint` is given goes on to a function inside it: nil is not false.
local function paint(flag)
	button.Color = flag and names.Off or names.On
	panel.Changed:Connect(function()
		print(flag)
	end)
end

panel.Touched:Connect(function()
	paint(nil)
end)
