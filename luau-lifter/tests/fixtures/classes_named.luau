local class Connection
	public connected
	private _signal
	private _handler
	function __init(self, signal, handler)
		self.connected = true
		self._signal = signal
		self._handler = handler
	end
	function fire(self, ...)
		if self.connected then
			self._handler(...)
		end
	end
	function disconnect(self)
		self.connected = false
		self._signal:remove(self)
	end
end

local class Signal
	private _connections
	private _age
	private _step
	function __init(self, step)
		self._connections = {}
		self._age = 0
		self._step = step or function(a, b)
			return a - b
		end
	end
	function connect(self, handler)
		local connection = Connection(self, handler)
		table.insert(self._connections, connection)
		return connection
	end
	function remove(self, connection)
		table.remove(self._connections, table.find(self._connections, connection))
	end
	function update(self, dt)
		self._age += dt
		for _, connection in self._connections do
			connection:fire(self._step(self._age, 1))
		end
	end
end

local class Tool
	public id
	function __init(self, id)
		self.id = id
	end
end

class Bag
	private _tools
	private _picked
	function __init(self)
		self._tools = {}
	end
	function put(self, id)
		self._tools[id] = Tool(id)
	end
	function pick(self, id)
		local tool = self._tools[id]
		self._picked = tool
		if tool then
			print(tool.id)
		end
	end
	function again(self)
		return self._picked.id
	end
end

local signal = Signal()
local connection = signal:connect(print)
signal:update(3)
connection:disconnect()
signal:update(1)
local bag = Bag()
bag:put("rope")
bag:pick("rope")
print(bag:again())
