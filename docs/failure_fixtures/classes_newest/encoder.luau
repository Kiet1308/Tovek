local ESCAPES = { ["\n"] = "\\n", ["\t"] = "\\t", ["\""] = "\\\"", ["\\"] = "\\\\" }
local class Encoder
	private _parts
	private _indent
	private _depth
	private _seen
	function __init(self, indent)
		self._indent = indent
		self:_reset()
	end
	private function _reset(self)
		self._parts = {}
		self._depth = 0
		self._seen = {}
	end
	private function _write(self, ...)
		for i = 1, select("#", ...) do
			table.insert(self._parts, (select(i, ...)))
		end
	end
	private function _newline(self)
		if self._indent then
			self:_write("\n", string.rep(" ", self._indent * self._depth))
		end
	end
	private function _string(self, value)
		self:_write("\"", (string.gsub(value, "[%c\"\\]", ESCAPES)), "\"")
	end
	private function _table(self, value)
		if self._seen[value] then error("cycle", 0) end
		self._seen[value] = true
		self._depth += 1
		if #value > 0 or next(value) == nil then
			self:_write("[")
			for i, item in ipairs(value) do
				if i > 1 then self:_write(",") end
				self:_newline()
				self:_value(item)
			end
			self._depth -= 1
			self:_newline()
			self:_write("]")
		else
			local keys = {}
			for key in value do table.insert(keys, key) end
			table.sort(keys)
			self:_write("{")
			for i, key in keys do
				if i ~= 1 then self:_write(",") end
				self:_newline()
				self:_string(key)
				self:_write(if self._indent then ": " else ":")
				self:_value(value[key])
			end
			self._depth -= 1
			self:_newline()
			self:_write("}")
		end
		self._seen[value] = nil
	end
	private function _value(self, value)
		local kind = type(value)
		if kind == "table" then
			self:_table(value)
		elseif kind == "string" then
			self:_string(value)
		elseif kind == "number" or kind == "boolean" then
			self:_write(tostring(value))
		elseif kind == "nil" then
			self:_write("null")
		else
			error("cannot encode a " .. kind, 0)
		end
	end
	function encode(self, value)
		self:_value(value)
		local text = table.concat(self._parts)
		self:_reset()
		return text
	end
end
print(Encoder():encode({ 1, "a\n\"b\"", true, { x = 1, y = {} } }))
print(Encoder(2):encode({ name = "n", list = { 1, 2 } }))
local loop = {}
loop.me = loop
print(pcall(function() return Encoder():encode(loop) end))
print(pcall(function() return Encoder():encode({ print }) end))
