Parser = {}
Parser.__index = Parser
function Parser.new(tokens) return setmetatable({ tokens = tokens, pos = 1 }, Parser) end
function Parser:current() return self.tokens[self.pos] end
function Parser:peekType() return self:current().type end
function Parser:advance() local t = self:current() self.pos += 1 return t end
return Parser
