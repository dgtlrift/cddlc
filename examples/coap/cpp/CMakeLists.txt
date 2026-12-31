# The C++ CoAP reference application: libcoap (with OpenSSL for DTLS and TLS),
# through a small RAII layer (src/coap.hpp), and the types and codec cddlc
# generates. build.sh runs cddlc first, and builds libcoap when pkg-config
# doesn't find it.
cmake_minimum_required(VERSION 3.17)
project(coap_device_app C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# The generated library (coap-device_cbor_cpp), from build/generated. Its
# tests aren't built: EXCLUDE_FROM_ALL.
set(GENERATED ${CMAKE_CURRENT_SOURCE_DIR}/build/generated/coap-device-cbor-cpp)
if(NOT EXISTS ${GENERATED}/CMakeLists.txt)
    message(FATAL_ERROR "no ${GENERATED}: run ./build.sh, which runs cddlc first")
endif()
add_subdirectory(${GENERATED} generated EXCLUDE_FROM_ALL)

# libcoap 4.3 with OpenSSL: a CMake package (a CMake build of libcoap, as
# build.sh makes), or pkg-config's libcoap-3-openssl (apt's libcoap3-dev).
find_package(OpenSSL REQUIRED)
find_package(libcoap 4.3 CONFIG QUIET)
if(libcoap_FOUND)
    set(COAP_LIB libcoap::coap-3)
else()
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(LIBCOAP REQUIRED IMPORTED_TARGET libcoap-3-openssl)
    set(COAP_LIB PkgConfig::LIBCOAP)
endif()

add_executable(coap-device
    src/main.cpp src/server.cpp src/client.cpp src/scenario.cpp src/transport.cpp src/model.cpp src/load.cpp src/load_phases.cpp)
# The load test runs a thread per client.
find_package(Threads REQUIRED)
target_link_libraries(coap-device PRIVATE coap-device_cbor_cpp ${COAP_LIB} OpenSSL::Crypto Threads::Threads)
target_compile_options(coap-device PRIVATE -Wall -Wextra)
target_compile_definitions(coap-device PRIVATE
    COAP_FIXTURES_DIR="${CMAKE_CURRENT_SOURCE_DIR}/../schema/fixtures")
