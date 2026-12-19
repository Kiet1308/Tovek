// Runs bytecode and the decompiled source of it in the same mock world and
// compares what the two do: every call that leaves the script, every store into
// what is not its own, every error and result, in order.
//
//     mock-world [-v] [--key N] [--level N] ORIGINAL.luaubc OUTPUT.luau driver.luau [SEED...]
//
// `--key` decodes the opcodes of the original (203 for Roblox's own files),
// `--level` compiles the output (what the original had: -O1 shares functions and
// folds powers that -O0 does not), `-v` prints both traces.
//
// One line for each seed: `OK`; `CUT`, one ran out of time or memory, or both of
// stack, and they agree as far as they came; `DIFF` with the two traces around
// the first difference; or `COMPILE` for an output that does not compile.
#include "lua.h"
#include "lualib.h"
#include "lobject.h"
#include "lstate.h"
#include "lapi.h"
#include "Luau/Common.h"
#include "Luau/Compiler.h"
#include "Luau/BytecodeBuilder.h"
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>
#include <unordered_map>

using Clock = std::chrono::steady_clock;
const int TAG = 77;
extern int mock_key;            // lvmload.cpp
TValue mock_iter;               // lvmexecute.cpp
static uint64_t g_seed;
static bool g_over, g_timeout, g_memory, g_deep;
static Clock::time_point g_deadline;
static std::vector<std::string> g_trace;
static size_t g_bytes;
// Tables and functions used as keys are visited in the order they were made.
static std::unordered_map<const void*, uint32_t> g_born;
static uint32_t g_births;
void mock_deep() { g_deep = true; }
void mock_born(const void* object) { g_born[object] = ++g_births; }

static uint64_t mix(uint64_t h) { h ^= h >> 33; h *= 0xff51afd7ed558ccdULL; h ^= h >> 33; h *= 0xc4ceb9fe1a85ec53ULL; return h ^ (h >> 33); }
static uint64_t hash(const char* s, size_t n) { uint64_t h = 1469598103934665603ULL; for (size_t i = 0; i < n; ++i) h = (h ^ (unsigned char)s[i]) * 1099511628211ULL; return mix(h); }

// Whether a closure is made anew or an equal one is used again is up to the
// compiler and the VM: those of one function that hold the same are equal.
static bool same(const TValue* a, const TValue* b, int depth)
{
    // A variable that a closure shares with others stands for what it holds.
    if (ttisupval(a)) a = upvalue(a)->v;
    if (ttisupval(b)) b = upvalue(b)->v;
    if (ttype(a) != ttype(b) || depth > 4) return false;
    if (!ttisfunction(a) || clvalue(a)->isC || clvalue(b)->isC) return luaO_rawequalObj(a, b);
    Closure *f = clvalue(a), *g = clvalue(b);
    if (f == g) return true;
    if (f->l.p != g->l.p) return false;
    for (int i = 0; i < f->nupvalues; ++i)
        if (!same(&f->l.uprefs[i], &g->l.uprefs[i], depth + 1)) return false;
    return true;
}

// What an equality gives in the mock world: -1 when the VM should decide itself.
int mock_eq(const TValue* a, const TValue* b)
{
    if (ttisfunction(a) && ttisfunction(b)) return same(a, b, 0);
    if (!ttisuserdata(a)) std::swap(a, b);
    if (!ttisuserdata(a) || uvalue(a)->tag != TAG) return -1;
    uint64_t k;
    if (ttisstring(b)) k = hash(svalue(b), tsvalue(b)->len);
    else if (ttisnumber(b)) { double d = nvalue(b); if (d == 0) d = 0; memcpy(&k, &d, 8); k = mix(k + 1); }
    else return -1;
    return mix(*(uint64_t*)uvalue(a)->data ^ k ^ g_seed) % 3 == 0;
}

static void* alloc(void*, void* p, size_t o, size_t n)
{
    if (!p) o = 0;
    if (!n) { g_bytes -= o; free(p); return nullptr; }
    if (g_bytes - o + n > 600u << 20) { g_memory = true; return nullptr; }
    void* r = realloc(p, n);
    if (r) g_bytes = g_bytes - o + n;
    return r;
}

static int f_hash(lua_State* L) { size_t n; const char* s = luaL_checklstring(L, 1, &n); lua_pushnumber(L, double(mix(hash(s, n) ^ mix(g_seed + 99)) >> 12)); return 1; }
static int f_make(lua_State* L)
{
    size_t n; const char* s = luaL_checklstring(L, 1, &n);
    char* data = (char*)lua_newuserdatatagged(L, 9 + n, TAG);
    *(uint64_t*)data = hash(s, n); memcpy(data + 8, s, n + 1);
    lua_getfield(L, LUA_REGISTRYINDEX, "mockmt"); lua_setmetatable(L, -2);
    return 1;
}
static int f_ismock(lua_State* L) { lua_pushboolean(L, lua_userdatatag(L, 1) == TAG); return 1; }
static int f_event(lua_State* L) { size_t n; const char* s = luaL_checklstring(L, 1, &n); if (!g_timeout && !g_memory && !g_deep) g_trace.emplace_back(s, n); return 0; }
static int f_stop(lua_State*) { g_over = true; return 0; }
static int f_deadline(lua_State*) { g_deadline = Clock::now() + std::chrono::milliseconds(2500); return 0; }
static int f_keys(lua_State* L)
{
    luaL_checktype(L, 1, LUA_TTABLE); lua_settop(L, 1);
    std::vector<double> nums; std::vector<std::string> strs; std::vector<std::pair<std::string, int>> mocks; int others = 0;
    lua_newtable(L); lua_newtable(L); // 2 result, 3 other keys
    lua_pushnil(L);
    while (lua_next(L, 1))
    {
        lua_pop(L, 1);
        if (lua_type(L, -1) == LUA_TNUMBER) nums.push_back(lua_tonumber(L, -1));
        else if (lua_type(L, -1) == LUA_TSTRING) { size_t n; const char* s = lua_tolstring(L, -1, &n); strs.emplace_back(s, n); }
        else
        {
            std::string name = lua_userdatatag(L, -1) == TAG ? (char*)lua_touserdata(L, -1) + 8 : lua_isboolean(L, -1) ? (lua_toboolean(L, -1) ? " true" : " false") : "";
            if (name.empty()) { char b[32]; snprintf(b, 32, "~%010u", g_born[lua_topointer(L, -1)]); name = b; }
            if (const float* v = lua_tovector(L, -1)) { char b[99]; snprintf(b, 99, " %.9g %.9g %.9g", v[0], v[1], v[2]); name = b; }
            lua_pushvalue(L, -1); lua_rawseti(L, 3, ++others); mocks.emplace_back(name, others);
        }
    }
    std::sort(nums.begin(), nums.end()); std::sort(strs.begin(), strs.end());
    int at = 0;
    for (double d : nums) { lua_pushnumber(L, d); lua_rawseti(L, 2, ++at); }
    for (auto& s : strs) { lua_pushlstring(L, s.data(), s.size()); lua_rawseti(L, 2, ++at); }
    std::sort(mocks.begin(), mocks.end());
    for (auto& m : mocks) { lua_rawgeti(L, 3, m.second); lua_rawseti(L, 2, ++at); }
    lua_settop(L, 2);
    return 1;
}
static int f_step(lua_State* L)
{
    int i = int(lua_tointeger(L, lua_upvalueindex(3)));
    for (;;)
    {
        lua_settop(L, 0);
        lua_rawgeti(L, lua_upvalueindex(2), ++i);
        lua_pushinteger(L, i); lua_replace(L, lua_upvalueindex(3));
        if (lua_isnil(L, 1)) return 1;
        lua_pushvalue(L, 1); lua_rawget(L, lua_upvalueindex(1));
        if (!lua_isnil(L, 2)) return 2;
    }
}
static int f_iter(lua_State* L)
{
    f_keys(L); lua_pushinteger(L, 0); lua_pushcclosure(L, f_step, "mockstep", 3);
    lua_pushnil(L); lua_pushnil(L);
    return 3;
}
static int f_namecall(lua_State* L)
{
    const char* name = lua_namecallatom(L, nullptr);
    if (!name) luaL_error(L, "no method name");
    lua_pushstring(L, name); lua_insert(L, 1);
    lua_getfield(L, LUA_REGISTRYINDEX, "mockcall"); lua_insert(L, 1);
    lua_call(L, lua_gettop(L) - 1, LUA_MULTRET);
    return lua_gettop(L);
}
static int f_setup(lua_State* L) // metatable of mocks, method handler, vector index
{
    lua_pushcfunction(L, f_namecall, "namecall"); lua_setfield(L, 1, "__namecall");
    lua_pushvalue(L, 1); lua_setfield(L, LUA_REGISTRYINDEX, "mockmt");
    lua_pushvalue(L, 2); lua_setfield(L, LUA_REGISTRYINDEX, "mockcall");
    lua_pushvector(L, 0, 0, 0); lua_newtable(L); lua_pushvalue(L, 3); lua_setfield(L, -2, "__index"); lua_setmetatable(L, -2);
    lua_pushstring(L, ""); lua_newtable(L); lua_pushvalue(L, 4); lua_setfield(L, -2, "__index"); lua_setmetatable(L, -2);
    return 0;
}
static int f_run(lua_State* L) // run(function|thread, ...) -> status, thread, results...
{
    int n = lua_gettop(L) - 1;
    lua_State* co;
    bool thread = lua_isthread(L, 1);
    if (thread) { co = lua_tothread(L, 1); lua_pushvalue(L, 1); }
    else co = lua_newthread(L);
    int threadAt = lua_gettop(L);
    if (!thread) { lua_pushvalue(L, 1); lua_xmove(L, co, 1); }
    if (!lua_checkstack(co, n + 10)) luaL_error(L, "stack");
    for (int i = 0; i < n; ++i) { lua_pushvalue(L, 2 + i); lua_xmove(L, co, 1); }
    int st = lua_resume(co, L, n);
    g_over = false;
    int r = st == LUA_OK || st == LUA_YIELD ? lua_gettop(co) : 1;
    if (!lua_checkstack(L, r + 4)) luaL_error(L, "stack");
    lua_pushstring(L, st == LUA_OK ? "ok" : st == LUA_YIELD ? "yield" : "err");
    lua_pushvalue(L, threadAt);
    if (st != LUA_OK && st != LUA_YIELD && lua_gettop(co) == 0) lua_pushstring(L, "?"); else lua_xmove(co, L, r);
    return 2 + r;
}

static std::string slurp(const char* p) { std::ifstream f(p, std::ios::binary); return {std::istreambuf_iterator<char>(f), {}}; }

static std::vector<std::string> pool(const std::string& d)
{
    std::vector<std::string> out; size_t at = 2;
    auto var = [&] { uint32_t v = 0; int s = 0; unsigned char b; do { b = d.at(at++); v |= uint32_t(b & 127) << s; s += 7; } while (b & 128); return v; };
    for (uint32_t n = var(); n; --n) { uint32_t l = var(); if (l && l < 40) out.push_back(d.substr(at, l)); at += l; }
    return out;
}

static std::vector<std::string> run(const std::string& code, int key, const std::string& driver, const std::vector<std::string>& words, std::string& status)
{
    g_trace.clear(); g_over = g_timeout = g_memory = g_deep = false; g_bytes = 0; g_born.clear(); g_births = 0; f_deadline(nullptr);
    lua_State* L = lua_newstate(alloc, nullptr);
    luaL_openlibs(L);
    lua_pushcfunction(L, f_iter, "iter"); mock_iter = *luaA_toobject(L, -1); lua_ref(L, -1); lua_pop(L, 1);
    lua_callbacks(L)->interrupt = [](lua_State* T, int gc) {
        if (gc >= 0) return;
        if (g_over || g_timeout) luaL_error(T, "LIMIT");
        if (Clock::now() > g_deadline) { g_timeout = true; luaL_error(T, "TIMEOUT"); }
    };
    status = "ok";
    mock_key = 1;
    if (luau_load(L, "=d", driver.data(), driver.size(), 0)) { status = std::string("driver: ") + lua_tostring(L, -1); return {}; }
    lua_newtable(L);
    struct { const char* n; lua_CFunction f; } fs[] = {{"hash", f_hash}, {"make", f_make}, {"ismock", f_ismock}, {"event", f_event}, {"stop", f_stop}, {"deadline", f_deadline}, {"keys", f_keys}, {"iter", f_iter}, {"setup", f_setup}, {"run", f_run}};
    for (auto& f : fs) { lua_pushcfunction(L, f.f, f.n); lua_setfield(L, -2, f.n); }
    lua_pushnumber(L, double(g_seed)); lua_setfield(L, -2, "seed");
    lua_newtable(L); for (size_t i = 0; i < words.size(); ++i) { lua_pushlstring(L, words[i].data(), words[i].size()); lua_rawseti(L, -2, int(i) + 1); } lua_setfield(L, -2, "words");
    if (lua_pcall(L, 1, 2, 0)) { status = std::string("driver: ") + lua_tostring(L, -1); lua_close(L); return {}; }
    mock_key = key;
    int env = lua_gettop(L) - 1;
    if (luau_load(L, "=s", code.data(), code.size(), env)) { status = std::string("load: ") + lua_tostring(L, -1); lua_close(L); return {}; }
    if (lua_pcall(L, 1, 0, 0) && !g_timeout && !g_memory) status = std::string("driver: ") + (lua_tostring(L, -1) ? lua_tostring(L, -1) : "?");
    if (g_timeout) status = "timeout"; else if (g_memory) status = "memory"; else if (g_deep) status = "deep";
    auto out = std::move(g_trace); g_trace = {};
    lua_close(L);
    return out;
}

int main(int argc, char** argv)
{
    bool verbose = false;
    int key = 1, level = 1;
    for (; argc > 1 && argv[1][0] == '-'; ++argv, --argc)
    {
        if (!strcmp(argv[1], "-v")) verbose = true;
        else if (!strcmp(argv[1], "--key") && argc > 2) key = atoi(argv[2]), ++argv, --argc;
        else if (!strcmp(argv[1], "--level") && argc > 2) level = atoi(argv[2]), ++argv, --argc;
        else return 2;
    }
    if (argc < 4) return 2;
    for (auto* flag = Luau::FValue<bool>::list; flag; flag = flag->next) flag->value = strcmp(flag->name, "LuauCallFeedback") == 0;
    std::string original = slurp(argv[1]), source = slurp(argv[2]);
    Luau::CompileOptions plain; Luau::CompileOptions opts; opts.vectorLib = "Vector3"; opts.vectorCtor = "new"; opts.vectorType = "Vector3"; opts.optimizationLevel = level;
    std::string driver = Luau::compile(slurp(argv[3]), plain), rebuilt = Luau::compile(source, opts);
    if (rebuilt[0] == 0) { printf("COMPILE %s\n", rebuilt.c_str() + 1); return 0; }
    std::vector<std::string> words = pool(original);
    std::vector<int> seeds; for (int i = 4; i < argc; ++i) seeds.push_back(atoi(argv[i])); if (seeds.empty()) seeds = {0};
    for (int seed : seeds)
    {
        g_seed = seed; std::string sa, sb;
        auto a = run(original, key, driver, words, sa), b = run(rebuilt, 1, driver, words, sb);
        if (verbose) { for (auto& s : a) printf("A %s\n", s.c_str()); for (auto& s : b) printf("B %s\n", s.c_str()); }
        size_t i = 0; while (i < a.size() && i < b.size() && a[i] == b[i]) ++i;
        // Both ran out of stack, each at a depth of its own.
        bool deep = sa == "deep" && sb == "deep" && (i == a.size() || i == b.size());
        bool cut = deep || (sa == "timeout" || sa == "memory") && i == a.size() || (sb == "timeout" || sb == "memory") && i == b.size();
        if (i == a.size() && i == b.size() && sa == sb) printf("OK %d %zu %s\n", seed, i, sa.c_str());
        else if (cut) printf("CUT %d %zu %s %s\n", seed, i, sa.c_str(), sb.c_str());
        else
        {
            printf("DIFF %d %zu %s | %s\n", seed, i, sa.c_str(), sb.c_str());
            size_t task = i; while (task > 0 && (task >= a.size() || a[task].compare(0, 4, "TASK"))) --task;
            if (task + 4 < i) printf("  = %s\n", a[task].substr(0, 300).c_str());
            for (size_t k = i < 4 ? 0 : i - 4; k < i; ++k) printf("  = %s\n", a[k].substr(0, 300).c_str());
            for (size_t k = i; k < i + 2; ++k) if (k < a.size()) printf("  - %s\n", a[k].substr(0, 500).c_str());
            for (size_t k = i; k < i + 2; ++k) if (k < b.size()) printf("  + %s\n", b[k].substr(0, 500).c_str());
        }
        fflush(stdout);
    }
    return 0;
}
