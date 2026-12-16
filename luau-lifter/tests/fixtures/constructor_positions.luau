local function build(step)
    return {
        title = "stages",
        jobs = {
            step(1),
            step(2),
            step(3),
        },
    }
end

local function send(use)
    local settings = { online = true, retries = 2 }
    return use(settings, { online = false, retries = 0 })
end

local function options(apply)
    apply({
        ["active"] = true,
        ["checked"] = true,
        ["retain"] = false,
        ["quiet"] = true,
    })
end

local function choose(callback, item, index, wrap)
    local id = if callback then callback(item, index) else item
    local list = if wrap then { item } else item
    return id, list
end

return { build = build, send = send, options = options, choose = choose }
