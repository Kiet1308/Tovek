local function enc(self, out)
	repeat while true do
		if self.high < 5 then
			for i = 1, self.pending do
				out(self, 1)
			end
		elseif self.low >= 5 then
			self.low -= 5
		else
			break
		end
		self.low = self.low * 2
	end until not D
end
return enc