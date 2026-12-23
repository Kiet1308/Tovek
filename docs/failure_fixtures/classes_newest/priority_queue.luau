local class PriorityQueue
	private _heap
	private _compare
	private _size
	function __init(self, compare)
		self._heap = {}
		self._size = 0
		self._compare = compare or function(a, b) return a < b end
	end
	private function _swap(self, i, j)
		local heap = self._heap
		heap[i], heap[j] = heap[j], heap[i]
	end
	private function _siftUp(self, index)
		while index > 1 do
			local parent = index // 2
			if not self._compare(self._heap[index], self._heap[parent]) then break end
			self:_swap(index, parent)
			index = parent
		end
	end
	private function _siftDown(self, index)
		while true do
			local smallest = index
			for child = index * 2, index * 2 + 1 do
				if child <= self._size and self._compare(self._heap[child], self._heap[smallest]) then
					smallest = child
				end
			end
			if smallest == index then return end
			self:_swap(index, smallest)
			index = smallest
		end
	end
	function push(self, value)
		self._size += 1
		self._heap[self._size] = value
		self:_siftUp(self._size)
	end
	function pop(self)
		if self._size == 0 then return nil end
		local top = self._heap[1]
		self._heap[1] = self._heap[self._size]
		self._heap[self._size] = nil
		self._size -= 1
		self:_siftDown(1)
		return top
	end
	function peek(self) return self._heap[1] end
	function isEmpty(self) return self._size == 0 end
	function __len(self) return self._size end
	function __iter(self)
		return function() return self:pop() end
	end
end
local q = PriorityQueue()
for _, v in { 5, 2, 9, 1, 7, 3 } do q:push(v) end
print(#q, q:peek())
print(q:pop(), q:pop(), #q)
for v in q do print(v) end
print(q:isEmpty(), q:pop())
local jobs = PriorityQueue(function(a, b) return a.priority > b.priority end)
jobs:push({ name = "low", priority = 1 })
jobs:push({ name = "high", priority = 9 })
jobs:push({ name = "mid", priority = 5 })
while not jobs:isEmpty() do print(jobs:pop().name) end
