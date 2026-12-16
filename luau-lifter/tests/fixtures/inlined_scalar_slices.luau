-- Each caller keeps a continuation outside a copied scalar region.
local function scale(v) return v * 2 + 1 end local function nested(n, m) return 3 * (scale(n) - m) end
local function inside(low, high) return low >= 0 and low < high end local function branch(a, b) if inside(a, b) then return 13 end return -4 end
local function plus(x) return x + 1 end local function list(n) local array = {7, plus(n)} return array[2], #array end
local function pack(first, second) return {one = first, two = second} end local function fields(a, b) local t = pack(a, b) return t.one, t.two end
local function manual(n, m) return 3 * (n * 2 + 1 - m) end
local function different(n, m) return 3 * (n * 2 + 2 - m) end
local function duplicated(n) return scale(n), n * 2 + 1 end
return {
    scale = scale, nested = nested, inside = inside, branch = branch, plus = plus,
    list = list, pack = pack, fields = fields, manual = manual,
    different = different, duplicated = duplicated,
}
