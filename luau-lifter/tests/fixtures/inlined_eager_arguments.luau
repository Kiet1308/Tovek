-- Keep each pair on one line so the source line alone cannot identify a helper.
local function reverse(first, second) return second - first end local function run(tap, a, b) local value = reverse(tap(a), tap(b)) return value end
local function manual(tap, a, b) local value = tap(b) - tap(a) return value end
local function opposite(tap, a, b) local first = tap(a) local second = tap(b) local value = first - second return value end
local function usedTwice(x, y) return x + x + y end local function twice(tap, a, b) local value = usedTwice(tap(a), tap(b)) return value end
local function skipTail(head, extra) return head + 3 end local function skipped(tap, a, b) local value = skipTail(a, tap(b)) return value end
local function separate(tap, a, b) tap(b) local value = a + 3 return value end
local function chained(tap, a, b) local value = tap(tap(a), b) return value end
return {
    reverse = reverse, run = run, manual = manual, opposite = opposite,
    usedTwice = usedTwice, twice = twice, skipTail = skipTail,
    skipped = skipped, separate = separate, chained = chained,
}
