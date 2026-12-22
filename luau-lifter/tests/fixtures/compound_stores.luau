local function stores(record, key, make, list)
	record.count += 1
	record[key] -= 2
	record.inner.sum *= 3
	record.inner.sum = record.inner.sum * 3
	make().value ..= "a"
	make().value = make().value .. "a"
	record.count = 1 + record.count
	record.other = record.count + 1
	list[#list] += key
	list[make()] //= 2
	Total += record.count
	Total = record.count + Total
	key ^= 2
	key = key - 1 - record.count
	key = 5 - key
	return key
end
return stores
