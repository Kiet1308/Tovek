local first = { make(), "x", (if ready then yes else no) }
local second = { config.a, ready and yes or no, config.b }
local third = { 1, [1] = 5, 2, (if ready then yes else no) }
local fourth = { 1, 2, [7] = 1000, (if ready then yes else no), 5 }
report(first, second, third, fourth)
