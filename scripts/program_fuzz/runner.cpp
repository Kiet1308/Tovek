// The working half of program_fuzz.py: many programs in one process.
//
//   program-fuzz [FLAGS] make LIST            compiles sources
//       rows: SOURCE<tab>O<tab>g<tab>BYTECODE; prints NOCOMPILE<tab>SOURCE<tab>why
//   program-fuzz [FLAGS] run LIST PRELUDE     runs bytecode against the output of a decompiler
//       rows: NAME<tab>BYTECODE<tab>OUTPUT<tab>SOURCE<tab>O<tab>g; prints a row for all that differ, then SUM
//
//   --flags 0|1   all flags of Luau off or on (the newest bytecode)
//   --threads N   --limit N (loop turns and calls of one run)
//   --few|--all   also at other levels, where the source itself still does the same
//
// The output is compiled at the level of its input. A program sees the real
// libraries and what the prelude defines; `log` writes all it is given.
#include "lua.h"
#include "lualib.h"
#include "lmem.h"
#include "lobject.h"
#include "lstate.h"

#include "Luau/BytecodeUtils.h"
#include "Luau/Common.h"
#include "Luau/Compiler.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iterator>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

using Clock = std::chrono::steady_clock;

#ifdef FIXED_POINTERS
// Luau 0.751 prints addresses by a key nobody can set: here they are all the
// same. It stands in for the one of the library (CMakeLists.txt).
uintptr_t lua_encodepointer(lua_State*, uintptr_t)
{
    return 0;
}
#endif

static std::string read(const std::string& path, bool* there = nullptr)
{
    std::ifstream file(path, std::ios::binary);
    if (there)
        *there = bool(file);
    return {std::istreambuf_iterator<char>(file), {}};
}

static std::vector<std::string> split(const std::string& text, char at)
{
    std::vector<std::string> parts;
    size_t from = 0, to;
    for (; (to = text.find(at, from)) != std::string::npos; from = to + 1)
        parts.push_back(text.substr(from, to - from));
    parts.push_back(text.substr(from));
    return parts;
}

// ---- one run

struct Run
{
    std::string out;
    size_t bytes = 0;
    long ticks = 0;
    long limit = 0;
    Clock::time_point end;
    // Stopped: at the limit, out of time or out of memory.
    bool cut = false;
};

static Run& run_of(lua_State* L)
{
    return *static_cast<Run*>(lua_callbacks(L)->userdata);
}

static void* allocate(void* of, void* block, size_t before, size_t size)
{
    Run& run = *static_cast<Run*>(of);
    if (!block)
        before = 0;
    if (!size)
    {
        run.bytes -= before;
        free(block);
        return nullptr;
    }
    if (run.bytes - before + size > 200u << 20)
    {
        run.cut = true;
        return nullptr;
    }
    void* moved = realloc(block, size);
    if (moved)
        run.bytes = run.bytes - before + size;
    return moved;
}

// Positions and addresses are not what a decompiler keeps.
static void write_text(Run& run, const char* s, size_t n)
{
    for (size_t i = 0; i < n; ++i)
    {
        size_t end = i + 2;
        if (s[i] == '~' && i + 2 < n && s[i + 1] == ':' && isdigit((unsigned char)s[end]))
        {
            while (end < n && isdigit((unsigned char)s[end]))
                ++end;
            if (end < n && s[end] == ':')
            {
                run.out += "@";
                i = end;
                continue;
            }
        }
        if (s[i] == '0' && i + 6 < n && s[i + 1] == 'x')
        {
            for (end = i + 2; end < n && isxdigit((unsigned char)s[end]);)
                ++end;
            if (end - i > 9)
            {
                run.out += "0x";
                i = end - 1;
                continue;
            }
        }
        run.out += s[i];
    }
}

static void write_value(lua_State* L, Run& run, int at, int depth);

static std::string value_text(lua_State* L, Run& run, int at, int depth)
{
    std::string before;
    before.swap(run.out);
    write_value(L, run, at, depth);
    before.swap(run.out);
    return before;
}

// The order of the hash part tells how a table was made, so the entries stand
// in the order of their keys.
static void write_table(lua_State* L, Run& run, int at, int depth)
{
    if (depth > 3 || !lua_checkstack(L, 8))
    {
        run.out += "{..}";
        return;
    }
    std::map<std::pair<double, std::string>, std::string> rows;
    int count = 0;
    lua_pushnil(L);
    while (lua_next(L, at))
    {
        if (++count > 400)
        {
            lua_pop(L, 2);
            break;
        }
        double number = lua_type(L, -2) == LUA_TNUMBER ? lua_tonumber(L, -2) : HUGE_VAL;
        rows[{number, value_text(L, run, -2, depth + 1)}] += value_text(L, run, -1, depth + 1);
        lua_pop(L, 1);
    }
    run.out += '{';
    for (auto& [key, value] : rows)
        run.out += key.second + '=' + value + ' ';
    bool meta = lua_getmetatable(L, at);
    lua_pop(L, meta);
    run.out += meta ? "}m" : "}";
}

static void write_value(lua_State* L, Run& run, int at, int depth)
{
    at = lua_absindex(L, at);
    char text[128];
    switch (lua_type(L, at))
    {
    case LUA_TNUMBER:
    {
        double number = lua_tonumber(L, at);
        const char* format = number != number ? "nan" : number == 0 && std::signbit(number) ? "-0" : "%.17g";
        snprintf(text, sizeof text, format, number);
        run.out += text;
        break;
    }
    case LUA_TSTRING:
    {
        size_t size;
        const char* string = lua_tolstring(L, at, &size);
        run.out += '"';
        write_text(run, string, size);
        run.out += '"';
        break;
    }
    case LUA_TNIL:
        run.out += "nil";
        break;
    case LUA_TBOOLEAN:
        run.out += lua_toboolean(L, at) ? "true" : "false";
        break;
    case LUA_TVECTOR:
    {
        const float* v = lua_tovector(L, at);
        snprintf(text, sizeof text, "<%.9g %.9g %.9g>", v[0], v[1], v[2]);
        run.out += text;
        break;
    }
    case LUA_TBUFFER:
    {
        size_t size;
        auto* bytes = static_cast<unsigned char*>(lua_tobuffer(L, at, &size));
        run.out += "buf:";
        for (size_t i = 0; i < std::min<size_t>(size, 64); ++i)
        {
            snprintf(text, sizeof text, "%02x", bytes[i]);
            run.out += text;
        }
        break;
    }
    case LUA_TTABLE:
        write_table(L, run, at, depth);
        break;
    default:
        run.out += lua_typename(L, lua_type(L, at));
    }
}

static int log_values(lua_State* L)
{
    Run& run = run_of(L);
    int count = lua_gettop(L);
    if (run.out.size() < 4u << 20 && !run.cut)
    {
        for (int i = 1; i <= count; ++i)
        {
            if (i > 1)
                run.out += ' ';
            write_value(L, run, i, 0);
        }
        run.out += '\n';
    }
    return 0;
}

// A program can read the lines of a message, which nobody keeps. And only
// JUMPBACK asks for the limit, though somebody may have written a loop with JUMP.
static void prepare(lua_State* L, Proto* p)
{
    if (p->lineinfo)
    {
        luaM_freearray(L, p->lineinfo, p->sizelineinfo, uint8_t, p->memcat);
        p->lineinfo = nullptr;
        p->abslineinfo = nullptr;
        p->sizelineinfo = 0;
    }
    for (int pc = 0; pc < p->sizecode; pc += Luau::getOpLength(LuauOpcode(LUAU_INSN_OP(p->code[pc]))))
    {
        Instruction& word = p->code[pc];
        if (LUAU_INSN_OP(word) == LOP_JUMP && LUAU_INSN_D(word) < 0)
            word = (word & ~0xffu) | LOP_JUMPBACK;
    }
    for (int i = 0; i < p->sizep; ++i)
        prepare(L, p->p[i]);
}

static void interrupt(lua_State* L, int gc)
{
    if (gc >= 0)
        return;
    Run& run = run_of(L);
    if (run.cut || ++run.ticks > run.limit || (run.ticks % 4096 == 0 && Clock::now() > run.end))
    {
        run.cut = true;
        luaL_error(L, "LIMIT");
    }
}

static std::string execute(const std::string& code, const std::string& prelude, long limit, bool& cut)
{
    Run run;
    run.end = Clock::now() + std::chrono::seconds(20);
    run.limit = limit;
    lua_State* L = lua_newstate(allocate, &run);
    luaL_openlibs(L);
    // Every address prints as 0.
    for (auto& key : L->global->ptrenckey)
        key = 0;
    for (const char* name : {"log", "print"})
    {
        lua_pushcfunction(L, log_values, "log");
        lua_setglobal(L, name);
    }
    lua_callbacks(L)->userdata = &run;
    if (luau_load(L, "=prelude", prelude.data(), prelude.size(), 0) || lua_pcall(L, 0, 0, 0))
    {
        fprintf(stderr, "prelude: %s\n", lua_tostring(L, -1));
        exit(3);
    }
    luaL_sandbox(L);
    lua_State* T = lua_newthread(L);
    luaL_sandboxthread(T);
    lua_callbacks(L)->interrupt = interrupt;
    if (luau_load(T, "=~", code.data(), code.size(), 0))
    {
        run.out = std::string("LOAD ") + lua_tostring(T, -1);
    }
    else
    {
        prepare(T, clvalue(T->top - 1)->l.p);
        lua_pushnumber(T, 7);
        lua_pushstring(T, "arg");
        lua_pushnil(T);
        int status = lua_resume(T, nullptr, 3);
        int count = lua_gettop(T);
        run.out += status == LUA_OK ? "RETURN" : status == LUA_YIELD ? "YIELD" : "ERROR";
        for (int i = status == LUA_OK ? 1 : std::max(count, 1); i <= count && status != LUA_YIELD; ++i)
        {
            run.out += ' ';
            write_value(T, run, i, 0);
        }
    }
    cut = run.cut;
    std::string out;
    out.swap(run.out);
    run.cut = true;
    lua_close(L);
    return out;
}

static std::string compile(const std::string& source, int o, int g)
{
    Luau::CompileOptions options;
    options.optimizationLevel = o;
    options.debugLevel = g;
    options.vectorLib = "vector";
    options.vectorCtor = "create";
    options.vectorType = "vector";
    return Luau::compile(source, options);
}

// ---- all of them

enum class Levels
{
    Own,
    Few,
    All,
};

struct Job
{
    std::string mode, prelude;
    std::vector<std::vector<std::string>> rows;
    Levels levels = Levels::Own;
    long limit = 200000;
    std::mutex lock;
    std::atomic<size_t> next{0};
    std::atomic<long> same{0}, cuts{0}, others{0};

    void say(const char* kind, const std::string& name, const std::string& what)
    {
        std::lock_guard guard(lock);
        printf("%s\t%s\t%s\n", kind, name.c_str(), what.c_str());
        fflush(stdout);
    }

    void make(const std::vector<std::string>& row)
    {
        std::string code = compile(read(row[0]), atoi(row[1].c_str()), atoi(row[2].c_str()));
        if (code[0] == 0)
            say("NOCOMPILE", row[0], code.substr(1));
        else
            std::ofstream(row[3], std::ios::binary) << code;
    }

    // Where two logs part, on one line each.
    static std::string parting(const std::string& a, const std::string& b, size_t at)
    {
        size_t from = at ? a.rfind('\n', at - 1) : std::string::npos;
        from = std::max(from == std::string::npos ? 0 : from + 1, at > 160 ? at - 160 : 0);
        auto part = [&](const std::string& text) {
            std::string line = text.substr(std::min(from, text.size()), 240);
            line.resize(std::min(line.find('\n', at - from), line.size()));
            std::replace(line.begin(), line.end(), '\n', '|');
            std::replace(line.begin(), line.end(), '\t', '|');
            return line;
        };
        return part(a) + "\t" + part(b);
    }

    bool agree(const std::string& name, const std::string& a, bool a_cut, const std::string& output, int o, int g, const char* kind)
    {
        std::string code = compile(output, o, g);
        if (code[0] == 0)
        {
            say("COMPILE", name, code.substr(1));
            return false;
        }
        bool b_cut;
        std::string b = execute(code, prelude, limit, b_cut);
        // An output that goes on and on is no other one. A few calls more are.
        if (b_cut && !a_cut)
            b = execute(code, prelude, limit * 16, b_cut);
        if (b_cut && !a_cut)
        {
            say(kind, name, "O" + std::to_string(o) + "g" + std::to_string(g) + "\tends\tdoes not end");
            return false;
        }
        size_t at = 0;
        while (at < a.size() && at < b.size() && a[at] == b[at])
            ++at;
        if (a_cut || b_cut)
        {
            // Stopped at the limit they agree as far as they came. A program may
            // catch the error of that and go on.
            ++cuts;
            bool told = a.find("LIMIT") != std::string::npos || b.find("LIMIT") != std::string::npos;
            if (at == std::min(a.size(), b.size()) || told || (a_cut && b_cut))
                return true;
        }
        if (a == b)
            return true;
        say(kind, name, "O" + std::to_string(o) + "g" + std::to_string(g) + "\t" + parting(a, b, at));
        return false;
    }

    void compare(size_t index)
    {
        const auto& row = rows[index];
        bool there;
        std::string output = read(row[2], &there);
        if (!there || output.empty())
            return say("EMPTY", row[0], "");
        int o = atoi(row[4].c_str()), g = atoi(row[5].c_str());
        bool cut;
        std::string log = execute(read(row[1]), prelude, limit, cut);
        if (!agree(row[0], log, cut, output, o, g, "DIFF"))
            return;
        ++same;
        for (int level = 0; levels != Levels::Own && level < 9; ++level)
        {
            if (level == o * 3 + g || (levels == Levels::Few && (index * 5 + level) % 4))
                continue;
            // The source itself may do something else there: that is Luau's.
            bool source_cut;
            if (cut || execute(compile(read(row[3]), level / 3, level % 3), prelude, limit, source_cut) != log || source_cut)
                continue;
            ++others;
            if (!agree(row[0], log, cut, output, level / 3, level % 3, "OTHER"))
                return;
        }
    }

    void work()
    {
        for (size_t index; (index = next++) < rows.size();)
            mode == "make" ? make(rows[index]) : compare(index);
    }
};

int main(int argc, char** argv)
{
    Job job;
    int threads = 4;
    bool on = false;
    int at = 1;
    for (; at < argc && argv[at][0] == '-'; ++at)
    {
        std::string flag = argv[at];
        if (flag == "--all")
            job.levels = Levels::All;
        else if (flag == "--few")
            job.levels = Levels::Few;
        else if (flag == "--flags" && at + 1 < argc)
            on = atoi(argv[++at]);
        else if (flag == "--threads" && at + 1 < argc)
            threads = atoi(argv[++at]);
        else if (flag == "--limit" && at + 1 < argc)
            job.limit = atol(argv[++at]);
    }
    job.mode = at < argc ? argv[at] : "";
    if (!(job.mode == "make" && argc == at + 2) && !(job.mode == "run" && argc == at + 3))
    {
        fprintf(stderr, "program-fuzz [FLAGS] make LIST | run LIST PRELUDE\n");
        return 2;
    }
    // The host needs CallFeedback for what the compiler writes then, and the
    // other one would undo that addresses print as 0.
    for (auto* flag = Luau::FValue<bool>::list; flag; flag = flag->next)
        if (!strncmp(flag->name, "Luau", 4))
            flag->value = (on && strcmp(flag->name, "LuauNewPointerEncode")) || !strcmp(flag->name, "LuauCallFeedback");
    for (auto& line : split(read(argv[at + 1]), '\n'))
        if (!line.empty())
            job.rows.push_back(split(line, '\t'));
    if (job.mode == "run")
        job.prelude = compile(read(argv[at + 2]), 1, 1);
    std::vector<std::thread> pool;
    for (int i = 0; i < threads; ++i)
        pool.emplace_back([&] { job.work(); });
    for (auto& thread : pool)
        thread.join();
    if (job.mode == "run")
        printf("SUM\t%zu programs, %ld the same, %ld stopped at the limit, %ld at other levels\n", job.rows.size(), job.same.load(),
            job.cuts.load(), job.others.load());
    return 0;
}
