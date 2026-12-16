local function fetch()
    local helper = require(game:GetService("Folder").Contents.Helper)
    local function inner()
        return helper
    end
    return inner()
end

local function magnitude()
    local abs = (math.abs)
    local folder = game:GetService("Folder")
    return abs(folder.Contents.Helper)
end

return { fetch = fetch, magnitude = magnitude }
