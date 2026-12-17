return function(value)
    local record = {} :: any
    record.value = tonumber(value)
    function record:Gamma() return self.value end
    function record:get() return self.value end
    function record:show() return self.value end
    function record:state() return self.value end
    function record:private() return self.value end
    function record:a() return self.value end
    function record:run() return self.value end
    function record:clean() return self.value end
    function record:go() return self.value end
    function record:init() return self.value end
    return record
end
