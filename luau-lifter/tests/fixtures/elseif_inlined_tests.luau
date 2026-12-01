-- An `elseif` chain whose tests each hold an inlined call.
local source, at = "", 1
local function peek()
	if at < #source then
		return string.sub(source, at + 1, at + 1)
	end
	return nil
end

local function token(text)
	source, at = text, 1
	local char = string.sub(source, 1, 1)
	local kind
	if char == "=" and peek() == "=" then
		kind = "EQ"
		at += #kind
	elseif char == "!" and peek() == "=" then
		kind = "NE"
		at += #kind
	elseif char == "<" and peek() == "=" then
		kind = "LE"
		at += #kind
	elseif char == ">" and peek() == "=" then
		kind = "GE"
		at += #kind
	elseif char == "*" and peek() == "*" then
		kind = "POW"
		at += #kind
	elseif char == "/" and peek() == "/" then
		kind = "IDIV"
		at += #kind
	elseif char == "<" and peek() == "<" then
		kind = "SHL"
		at += #kind
	elseif char == ">" and peek() == ">" then
		kind = "SHR"
		at += #kind
	elseif char == "." and peek() == "." then
		kind = "CAT"
		at += #kind
	elseif char == "-" and peek() == ">" then
		kind = "ARROW"
		at += #kind
	elseif char == ":" and peek() == ":" then
		kind = "CAST"
		at += #kind
	elseif char == "&" and peek() == "&" then
		kind = "AND"
		at += #kind
	elseif char == "|" and peek() == "|" then
		kind = "OR"
		at += #kind
	elseif char == "+" and peek() == "+" then
		kind = "INC"
		at += #kind
	elseif char == "~" and peek() == "~" then
		kind = "INV"
		at += #kind
	else
		kind = "CHAR"
		at += #kind
	end
	while at < #text do
		at += 1
	end
	return kind, at
end

for _, text in { "==", "!=", "<=", ">=", "**", "//", "<<", ">>", "..", "->", "::", "&&", "||", "++", "~~", "~=", "=", "" } do
	print(text, token(text))
end
