# Cross-compiling to s390x, a big-endian target, and running what's built
# under QEMU user-mode emulation (dgtlrift/cddlc#496). CMake reads this from
# the CMAKE_TOOLCHAIN_FILE environment variable, so the build tests and
# scripts/interop.sh need no change: their configure picks it up, and CTest
# runs each test through CMAKE_CROSSCOMPILING_EMULATOR.
#
# Needs gcc-s390x-linux-gnu, g++-s390x-linux-gnu and qemu-user (Debian and
# Ubuntu): .github/workflows/big-endian.yml installs them.
set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR s390x)

set(CMAKE_C_COMPILER s390x-linux-gnu-gcc)
set(CMAKE_CXX_COMPILER s390x-linux-gnu-g++)

# -L: the target's libc and loader.
set(CMAKE_CROSSCOMPILING_EMULATOR qemu-s390x -L /usr/s390x-linux-gnu)

# Headers and libraries from the target's root; programs from the host's.
set(CMAKE_FIND_ROOT_PATH /usr/s390x-linux-gnu)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)
