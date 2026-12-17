-- The host provides paths and one already compiled function per module.
local chunks = table.pack(...)
assert(chunks.n == #paths)
local root, modules, cache, loading = { Name = "Roact" }, {}, {}, {}
local spec
local names = {}
for index, path in ipairs(paths) do
    local node = root
    if path ~= "init" then
        for part in string.gmatch(path, "[^/]+") do
            if not node[part] then
                node[part] = { Parent = node, Name = part }
            end
            node = node[part]
        end
    end
    assert(not modules[node], "duplicate module")
    names[node] = path
    modules[node] = chunks[index]
    if index == 1 then
        spec = node
    end
end

local function describe(name, body)
    print("suite", name)
    body()
end

local function it(name, body)
    print("case", name)
    body()
    print("passed")
end

local function itSKIP(name, _)
    print("skip", name)
end

local function expect(actual)
    local function verify(kind, value)
        assert(value, "failed expectation " .. kind)
        print("check", kind)
    end
    local function equal(expected)
        verify("equal", actual == expected)
    end
    local function a(kind)
        verify("type", type(actual) == kind)
    end
    local function ok()
        verify("ok", actual)
    end
    local function absent()
        verify("absent", not actual)
    end
    local function throws()
        assert(type(actual) == "function")
        verify("throw", not pcall(actual))
    end
    local function unequal(expected)
        verify("unequal", actual ~= expected)
    end
    local negative = { equal = unequal, be = { ok = absent } }
    return {
        to = { equal = equal, be = { ok = ok, a = a }, throw = throws, never = negative },
        never = { to = negative },
    }
end

local globals = getfenv()
local function loadModule(node)
    local chunk = assert(modules[node], "unregistered module")
    print("require", names[node])
    if cache[node] ~= nil then
        return cache[node]
    end
    assert(not loading[node], "recursive import")
    loading[node] = true
    setfenv(chunk, setmetatable({
        script = node, require = loadModule, describe = describe, it = it, itSKIP = itSKIP, expect = expect,
    }, { __index = globals }))
    local value = chunk()
    assert(value ~= nil, "empty export")
    loading[node], cache[node] = nil, value
    return value
end

loadModule(spec)()
print("complete", chunks.n)
