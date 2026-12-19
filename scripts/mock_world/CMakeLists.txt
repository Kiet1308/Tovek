cmake_minimum_required(VERSION 3.19)
project(TovekMockWorld LANGUAGES CXX)
if(NOT LUAU_SOURCE_DIR)
    message(FATAL_ERROR "Set LUAU_SOURCE_DIR to the pinned Luau checkout")
endif()
execute_process(COMMAND git -C "${LUAU_SOURCE_DIR}" rev-parse HEAD
    OUTPUT_VARIABLE LUAU_REV OUTPUT_STRIP_TRAILING_WHITESPACE COMMAND_ERROR_IS_FATAL ANY)
if(NOT LUAU_REV STREQUAL "c2ec0d4e5ca50796ba174a7565298f59aa572268")
    message(FATAL_ERROR "The mock world patches the pinned Luau revision")
endif()
find_package(Python3 REQUIRED COMPONENTS Interpreter)
set(PATCHED "${CMAKE_CURRENT_BINARY_DIR}/patched")
execute_process(COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/patch_vm.py" "${LUAU_SOURCE_DIR}" "${PATCHED}"
    COMMAND_ERROR_IS_FATAL ANY)
set(LUAU_BUILD_CLI OFF CACHE BOOL "" FORCE)
set(LUAU_BUILD_TESTS OFF CACHE BOOL "" FORCE)
add_subdirectory("${LUAU_SOURCE_DIR}" luau EXCLUDE_FROM_ALL)
# The patched files come before the library that holds the original ones.
add_executable(mock-world main.cpp "${PATCHED}/lvmload.cpp" "${PATCHED}/lvmexecute.cpp" "${PATCHED}/ltable.cpp"
    "${PATCHED}/lfunc.cpp" "${PATCHED}/ludata.cpp" "${PATCHED}/ldo.cpp")
target_compile_features(mock-world PRIVATE cxx_std_17)
target_include_directories(mock-world PRIVATE "${LUAU_SOURCE_DIR}/VM/src")
target_link_libraries(mock-world PRIVATE Luau.Compiler Luau.VM Luau.Common)
