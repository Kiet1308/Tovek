for i = 2, 0, -1 do
	print("step", math.clamp(-i, -4, 4))
end
for i = 2, 1, -1 do
	print("near", math.clamp(-i, -4, 4))
end
