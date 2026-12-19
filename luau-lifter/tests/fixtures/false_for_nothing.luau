local M = {}

-- What `and` gives for a missing `p` is nil, which `or false` turns around.
function M.same(p, q)
	return p and p.x == q or false
end

function M.either(p, q)
	return p and (p.x == q or p.y == q) or false
end

-- These say it themselves.
function M.given(p, q)
	return p ~= nil and p.x == q or false
end

function M.first(p, q)
	return p or q == 1 or false
end

return M
