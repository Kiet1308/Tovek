-- These private argument intervals stop immediately before the shared read.
local function put(t, x) t.value = x end local function set(obj, n) put(obj, n) return obj.value end
local function add(target, delta) target.value += delta end local function increment(obj, n) add(obj, n) return obj.value end
local function maybe(dst, enabled, input) if enabled then dst.value = input end end local function guarded(obj, yes, n) maybe(obj, yes, n) return obj.value end
local function notify(record, cb, data) record.value = cb(data) cb(record.value + 1) end local function publish(obj, tap, n) notify(obj, tap, n) return obj.value end
local function keyed(receiver, index, item) receiver[index] = item end local function dynamic(obj, key, n) keyed(obj, key, n) return obj[key] end
local function manual(obj, n) obj.value = n return obj.value end
local function different(obj, n) put(obj, n) return obj.other end
local function bypass(obj, yes, n) if yes then return n end put(obj, n) return obj.value end
return {
    put = put, set = set, add = add, increment = increment, maybe = maybe,
    guarded = guarded, notify = notify, publish = publish, keyed = keyed,
    dynamic = dynamic, manual = manual, different = different, bypass = bypass,
}
