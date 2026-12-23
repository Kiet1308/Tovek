export function clamp(v, lo, hi)
	return math.max(lo, math.min(v, hi))
end
export class Slider
	public value
	function set(self, v)
		self.value = v
	end
end
