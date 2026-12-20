local part, speed = ...
part.CFrame = CFrame.Angles(0, math.rad(90), math.rad(-22.5))
part.Wait = math.huge
print(speed * 2 * math.pi, speed * (math.pi / 180), math.sin(speed) * (2 * math.pi), -math.pi)
return { math.rad(45), 1.57, math.pi / 2 }
