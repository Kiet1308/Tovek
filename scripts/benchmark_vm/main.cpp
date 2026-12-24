// Execute compiler-produced bytecode with an independently compiled driver.
// No filesystem, module loader, loadstring or network API is exposed to Luau.
#include "lua.h"
#include "lualib.h"
#include "Luau/Common.h"
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iterator>
#include <stdexcept>
#include <string>

struct Budget
{
    size_t bytes = 0;
    std::chrono::steady_clock::time_point deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
};

static void* allocate(void* context, void* pointer, size_t oldSize, size_t newSize)
{
    Budget& budget = *static_cast<Budget*>(context);
    if (!pointer) oldSize = 0;
    if (!newSize)
    {
        budget.bytes -= oldSize;
        free(pointer);
        return nullptr;
    }
    // Luau's collector goes by the clock: a program that needed 170 MB takes 255 on a busy machine.
    const size_t most = 512 * 1024 * 1024;
    if (newSize > most || budget.bytes - oldSize > most - newSize)
        return nullptr;
    void* result = realloc(pointer, newSize);
    if (result) budget.bytes = budget.bytes - oldSize + newSize;
    return result;
}

static std::string read(const char* path)
{
    std::ifstream stream(path, std::ios::binary);
    if (!stream) throw std::runtime_error("cannot read bytecode");
    return std::string(std::istreambuf_iterator<char>(stream), {});
}

// Pass unexecuted chunks as varargs. Only the host can supply bytecode.
// The driver controls module identities, dependencies and initialization.
static int runChunks(lua_State* state, int count, char** paths)
{
    if (!lua_checkstack(state, count))
        throw std::runtime_error("insufficient space for chunk arguments");
    for (int i = 0; i < count; ++i)
    {
        std::string bytes = read(paths[i]);
        std::string name = i == 0 ? "@driver" : "@chunk" + std::to_string(i);
        int status = luau_load(state, name.c_str(), bytes.data(), bytes.size(), 0);
        if (status)
            return status;
    }
    return lua_pcall(state, count - 1, 0, 0);
}

int main(int argc, char** argv)
{
    bool chunks = argc > 1 && strcmp(argv[1], "--chunks") == 0;
    if (chunks ? argc < 4 : argc != 3)
    {
        fprintf(stderr, "usage: benchmark-vm subject.luaubc driver.luaubc\n"
                        "       benchmark-vm --chunks driver.luaubc module.luaubc ...\n");
        return 2;
    }
    // Match --fflags=false, enabling only execution of serialized CALLFB, and of classes for bytecode that has them (version 100).
    bool classes = !chunks && read(argv[1]).substr(0, 1) == "\x64";
    for (auto* flag = Luau::FValue<bool>::list; flag; flag = flag->next)
        flag->value = strcmp(flag->name, "LuauCallFeedback") == 0 || (classes && strcmp(flag->name, "DebugLuauUserDefinedClassesRuntime") == 0);
    Budget budget;
    lua_State* state = lua_newstate(allocate, &budget);
    if (!state) return 3;
    luaL_openlibs(state);
    luaL_sandbox(state);
    luaL_sandboxthread(state);
    lua_callbacks(state)->userdata = &budget;
    lua_callbacks(state)->interrupt = [](lua_State* thread, int gc) {
        // Below zero while the program runs, else the state of the collector.
        if (gc >= 0 || std::chrono::steady_clock::now() <= static_cast<Budget*>(lua_callbacks(thread)->userdata)->deadline)
            return;
        // As an error the program could catch it and say something else.
        fflush(stdout);
        fprintf(stderr, "benchmark runtime timeout\n");
        _Exit(1);
    };
    int status = 0;
    try
    {
        if (chunks)
            status = runChunks(state, argc - 2, argv + 2);
        else
        {
            std::string subject = read(argv[1]), driver = read(argv[2]);
            status = luau_load(state, "@subject", subject.data(), subject.size(), 0);
            if (!status) status = lua_pcall(state, 0, 1, 0);
            if (!status)
            {
                lua_setglobal(state, "f");
                status = luau_load(state, "@driver", driver.data(), driver.size(), 0);
                if (!status) status = lua_pcall(state, 0, 0, 0);
            }
        }
        if (status) fprintf(stderr, "%s\n", lua_tostring(state, -1));
    }
    catch (const std::exception& error)
    {
        fprintf(stderr, "%s\n", error.what());
        status = 4;
    }
    lua_close(state);
    return status ? 1 : 0;
}
