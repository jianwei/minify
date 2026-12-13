cmake_minimum_required(VERSION 3.20)
project(minify_cpp LANGUAGES CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
option(BUILD_TESTING "构建回归测试和阶段基准" OFF)
find_package(Threads REQUIRED)
find_package(OpenSSL REQUIRED COMPONENTS Crypto)
find_package(ZLIB REQUIRED)
find_package(nlohmann_json 3.10 REQUIRED)

set(HTTPLIB_INCLUDE_DIR "" CACHE PATH "cpp-httplib v0.28.0 单头文件目录")
set(HTTPLIB_SHA256 9e5cafaa227dad5c10e837990a736cecaff03258f50d37067cedeee1dba5d344)
if(NOT HTTPLIB_INCLUDE_DIR)
    set(HTTPLIB_INCLUDE_DIR "${CMAKE_CURRENT_BINARY_DIR}/include")
    file(MAKE_DIRECTORY "${HTTPLIB_INCLUDE_DIR}")
    file(DOWNLOAD "https://raw.githubusercontent.com/yhirose/cpp-httplib/v0.28.0/httplib.h"
        "${HTTPLIB_INCLUDE_DIR}/httplib.h" TLS_VERIFY ON
        EXPECTED_HASH SHA256=${HTTPLIB_SHA256})
endif()
# PHP 和 Rust 的动态资源忽略 Range。上游会在路由之前返回 416，
# 因此只在构建目录的副本禁用自动范围处理，仍将原始请求头传给 PHP。
file(SHA256 "${HTTPLIB_INCLUDE_DIR}/httplib.h" header_hash)
if(NOT header_hash STREQUAL HTTPLIB_SHA256)
    message(FATAL_ERROR "请提供原版 cpp-httplib v0.28.0 单头文件")
endif()
file(READ "${HTTPLIB_INCLUDE_DIR}/httplib.h" header)
string(REPLACE "if (req.has_header(\"Range\")) {" "if (false) {" header "${header}")
# 兼容转发关闭路径编码时直接写原始 URL，避免客户端对查询参数排序、
# 去重，或将末尾的数字版本号改写成带等号的键值对。
string(REPLACE "auto query_pos = req.path.find('?');"
    "auto query_pos = path_encode_ ? req.path.find('?') : std::string::npos;" header "${header}")
file(CONFIGURE OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/http/httplib.h" CONTENT "@header@" @ONLY)

set(STYLES_LIB "" CACHE FILEPATH "已编译的 libminify_styles.a")
if(NOT STYLES_LIB)
    find_program(CARGO cargo REQUIRED)
    set(STYLES_LIB "${CMAKE_CURRENT_BINARY_DIR}/styles/release/libminify_styles.a")
    file(GLOB_RECURSE STYLE_SOURCES CONFIGURE_DEPENDS styles/src/*.rs ../rust/src/*.rs)
    add_custom_command(OUTPUT "${STYLES_LIB}"
        COMMAND "${CARGO}" build --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/styles/Cargo.toml"
                --locked --release --target-dir "${CMAKE_CURRENT_BINARY_DIR}/styles"
        DEPENDS ${STYLE_SOURCES} styles/Cargo.toml styles/Cargo.lock ../rust/Cargo.toml
        VERBATIM)
    add_custom_target(styles DEPENDS "${STYLES_LIB}")
endif()
add_library(minify STATIC src/config.cpp src/resolver.cpp src/transform.cpp src/css.cpp
    src/js.cpp src/protocol.cpp src/static_service.cpp src/cache.cpp)
if(TARGET styles)
    add_dependencies(minify styles)
endif()
target_include_directories(minify PUBLIC src)
target_include_directories(minify SYSTEM PUBLIC "${CMAKE_CURRENT_BINARY_DIR}/http")
target_compile_options(minify PRIVATE -Wall -Wextra -Wpedantic)
target_link_libraries(minify PUBLIC "${STYLES_LIB}" Threads::Threads ${CMAKE_DL_LIBS}
    OpenSSL::Crypto ZLIB::ZLIB nlohmann_json::nlohmann_json)
add_executable(minify-cpp src/main.cpp)
target_compile_options(minify-cpp PRIVATE -Wall -Wextra -Wpedantic)
# cpp-httplib 默认 backlog 为 5，并发建连时会让内核丢弃 SYN 并触发约 1 秒重传。
target_compile_definitions(minify-cpp PRIVATE CPPHTTPLIB_LISTEN_BACKLOG=1024)
target_link_libraries(minify-cpp PRIVATE minify)

if(BUILD_TESTING)
    enable_testing()
    set(TEST_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../__tests__/cpp")
    foreach(name js css resolver protocol static_service cache transform)
        add_executable(test-${name} "${TEST_ROOT}/src/${name}.cpp")
        target_compile_options(test-${name} PRIVATE -UNDEBUG)
        target_link_libraries(test-${name} PRIVATE minify)
        add_test(NAME ${name} COMMAND test-${name})
    endforeach()
    add_executable(cpp-stages "${TEST_ROOT}/stages.cpp")
    target_link_libraries(cpp-stages PRIVATE minify)
    find_package(Python3 COMPONENTS Interpreter REQUIRED)
    add_test(NAME options-http COMMAND "${Python3_EXECUTABLE}" -B
        "${TEST_ROOT}/options_http.py" $<TARGET_FILE:minify-cpp>)
endif()
