local function reverse(first, second)
    return second - first
end
local function backwards(tap, a, b)
    local value = reverse(tap(a), tap(b))
    return value
end
local function twice(x, y)
    return x + x + y
end
local function reused(tap, a, b)
    local value = twice(tap(a), b)
    return value
end
local function choose(flag, x)
    return flag and x or 7
end
local function guarded(tap, a, b)
    local value = choose(b, tap(a))
    return value
end
local function separate(tap, a, b)
    local first, second = tap(a), tap(b)
    return second - first
end
local function forwards(tap, a, b)
    return tap(b) - tap(a)
end
local function shared(tap, a, b)
    local x = tap(a)
    return x + x + b
end
local function duplicated(tap, a, b)
    return tap(a) + tap(a) + b
end
local function conditional(tap, a, b)
    return b and tap(a) or 7
end
local function prior(tap, a, b)
    local x = tap(a)
    return b and x or 7
end
local function square(x)
    return x * x
end
local function another(x)
    return x * x
end
local function ambiguous(tap, a, b)
    local value = square(tap(a))
    return value
end
return {
    reverse = reverse, backwards = backwards, twice = twice, reused = reused,
    choose = choose, guarded = guarded, separate = separate, forwards = forwards,
    shared = shared, duplicated = duplicated, conditional = conditional, prior = prior,
    square = square, another = another, ambiguous = ambiguous,
}
