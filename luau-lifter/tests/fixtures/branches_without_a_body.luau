local function watch(status, list, flag)
	if status == Enum.AssetFetchStatus.Failure then
	end
	if flag and list.open then
	end
	for _, item in list do
		if item < 3 then
		end
	end
	local open = if list.open ~= nil then list.open else true
	local shut = if not flag then false else true
	local other = if not flag then false else list.other
	print(open, shut, other)
	if list:find(status) then
	else
		print("none")
	end
end
return watch
