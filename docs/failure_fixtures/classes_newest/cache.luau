local class Node
	public key
	public value
	public prev
	public next
end
local class LRUCache
	private _map
	private _head
	private _tail
	private _count
	public capacity
	public hits
	public misses
	function __init(self, capacity)
		self.capacity = capacity
		self._map = {}
		self._count = 0
		self.hits = 0
		self.misses = 0
	end
	private function _unlink(self, node)
		local prev, next = node.prev, node.next
		if prev then prev.next = next else self._head = next end
		if next then next.prev = prev else self._tail = prev end
		node.prev = nil
		node.next = nil
	end
	private function _pushFront(self, node)
		node.next = self._head
		if self._head then self._head.prev = node else self._tail = node end
		self._head = node
	end
	function get(self, key)
		local node = self._map[key]
		if not node then
			self.misses += 1
			return nil
		end
		self.hits += 1
		self:_unlink(node)
		self:_pushFront(node)
		return node.value
	end
	function set(self, key, value)
		local node = self._map[key]
		if node then
			node.value = value
			self:_unlink(node)
			self:_pushFront(node)
			return
		end
		if self._count >= self.capacity then
			local oldest = self._tail
			self:_unlink(oldest)
			self._map[oldest.key] = nil
			self._count -= 1
		end
		node = Node { key = key, value = value }
		self._map[key] = node
		self:_pushFront(node)
		self._count += 1
	end
	function keys(self)
		local keys = {}
		local node = self._head
		while node do
			table.insert(keys, node.key)
			node = node.next
		end
		return keys
	end
	function getHitRate(self)
		local total = self.hits + self.misses
		return if total == 0 then 0 else self.hits / total
	end
end
local cache = LRUCache(3)
for i, key in { "a", "b", "c" } do cache:set(key, i) end
print(cache:get("a"), cache:get("z"))
cache:set("d", 4)
print(table.concat(cache:keys(), " "), cache:get("b"), cache:getHitRate())
cache:set("c", 30)
print(cache:get("c"), table.concat(cache:keys(), " "))
