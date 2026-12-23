local MAX_STACK = 64
local class ItemStack
	public id
	public amount
	function __init(self, id, amount)
		self.id = id
		self.amount = math.min(amount, MAX_STACK)
	end
	function getSpace(self) return MAX_STACK - self.amount end
	function split(self, amount)
		amount = math.clamp(amount, 1, self.amount)
		self.amount -= amount
		return ItemStack(self.id, amount)
	end
	function __tostring(self) return `{self.id} x{self.amount}` end
end
local class Inventory
	private _slots
	private _capacity
	private _locked
	public onChanged
	function __init(self, capacity)
		self._capacity = capacity
		self._slots = {}
		self._locked = false
	end
	private function _notify(self, slot)
		if self.onChanged then
			self.onChanged(slot, self._slots[slot])
		end
	end
	private function _findSlot(self, id)
		for slot = 1, self._capacity do
			local stack = self._slots[slot]
			if stack and stack.id == id and stack:getSpace() > 0 then
				return slot
			end
		end
		return nil
	end
	private function _findEmpty(self)
		for slot = 1, self._capacity do
			if not self._slots[slot] then
				return slot
			end
		end
		return nil
	end
	function add(self, id, amount)
		if self._locked then
			return amount
		end
		while amount > 0 do
			local slot = self:_findSlot(id)
			if slot then
				local stack = self._slots[slot]
				local moved = math.min(amount, stack:getSpace())
				stack.amount += moved
				amount -= moved
				self:_notify(slot)
			else
				slot = self:_findEmpty()
				if not slot then
					break
				end
				local stack = ItemStack(id, amount)
				self._slots[slot] = stack
				amount -= stack.amount
				self:_notify(slot)
			end
		end
		return amount
	end
	function remove(self, id, amount)
		local removed = 0
		for slot = self._capacity, 1, -1 do
			local stack = self._slots[slot]
			if stack and stack.id == id then
				local taken = math.min(stack.amount, amount - removed)
				stack.amount -= taken
				removed += taken
				if stack.amount == 0 then
					self._slots[slot] = nil
				end
				if removed == amount then break end
			end
		end
		return removed
	end
	function count(self, id)
		local total = 0
		for _, stack in self._slots do
			if stack.id == id then total += stack.amount end
		end
		return total
	end
	function setLocked(self, locked) self._locked = locked end
	function isLocked(self) return self._locked end
	function getCapacity(self) return self._capacity end
	function describe(self)
		local lines = {}
		for slot = 1, self._capacity do
			local stack = self._slots[slot]
			table.insert(lines, stack and tostring(stack) or "-")
		end
		return table.concat(lines, ", ")
	end
end
local bag = Inventory(4)
local events = 0
bag.onChanged = function(slot, stack) events += slot end
print(bag:add("wood", 100), bag:describe())
print(bag:add("stone", 10), bag:describe())
print(bag:add("wood", 200), bag:describe())
print(bag:remove("wood", 70), bag:count("wood"), bag:count("iron"), bag:describe())
bag:setLocked(true)
print(bag:add("iron", 1), bag:isLocked(), bag:getCapacity(), events)
print(tostring(ItemStack("a", 90):split(10)))
