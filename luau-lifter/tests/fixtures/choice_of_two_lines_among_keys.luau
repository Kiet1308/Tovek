-- An item that an `if` of two lines chooses, with a key stored before it and
-- one after, in registers a loop above had for its variables. The lines say
-- "a local declared above its reader"; inside a constructor there is none.
do
	for key, value in { 0, 1 } do
	end
end
do
	local list = { { 1, "a" }, [-1] = make(), 1 / 0, (if flag then "first"
		else "second"), [true] = math.huge, tail(2, 1) }
	report(list)
end
