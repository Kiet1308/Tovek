
class Node
	public value
	public next
	function toList(self)
		local l = List.new { head = self, count = 0 }
		local n = self
		while n do
			l.count += 1
			n = n.next
		end
		return l
	end
end
class List
	public head
	public count
	function push(self, v)
		self.head = Node.new { value = v, next = self.head }
		self.count += 1
		return self
	end
	function each(self, f)
		local n = self.head
		while n do
			f(n.value)
			n = n.next
		end
	end
end
local l = Node.new { value = 1, next = Node.new { value = 2 } }:toList():push(0)
l:each(print)
print(l.count)
