# Dolphin overlay icon plugin: sync status emblems for the Rusty Drive
# synced folder. Built independently of the Rust workspace with:
#
#   cmake -B build -DCMAKE_INSTALL_PREFIX=$HOME/.local
#   cmake --build build
#   cmake --install build
#
# The plugin lands in <prefix>/lib/qt6/plugins/kf6/overlayicon/ and the
# emblems in <prefix>/share/icons/hicolor/32x32/emblems/.

cmake_minimum_required(VERSION 3.16)
project(ProtonDriveDolphinOverlay VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

# kcoreaddons_add_plugin falls back to a static archive when shared
# libraries are off; Dolphin loads overlay plugins as modules.
option(BUILD_SHARED_LIBS "Build shared libraries" ON)

# The version matters: below 5.240 ECM's QtVersionOption defaults to
# Qt 5, and KDEInstallDirs' qmake query then probes Qt5Core, which
# poisons QT_DEFAULT_MAJOR_VERSION for Qt6Qml's macros.
find_package(ECM 5.240 REQUIRED NO_MODULE)
set(CMAKE_MODULE_PATH ${ECM_MODULE_PATH})
include(KDEInstallDirs)
include(KDECMakeSettings)

# KDEInstallDirs puts user-prefix plugins in lib/plugins, but Qt
# looks for plugins in lib/qt6/plugins. Note: Dolphin discovers
# overlay plugins only through Qt's library paths, so the plugin must
# be installed with a /usr prefix (or copied there) to be picked up.
set(KDE_INSTALL_PLUGINDIR "${KDE_INSTALL_LIBDIR}/qt6/plugins")

find_package(Qt6 REQUIRED COMPONENTS Core DBus Qml)
find_package(KF6CoreAddons REQUIRED)
find_package(KF6KIO REQUIRED)

kcoreaddons_add_plugin(proton_drive_overlay
    SOURCES
        src/proton_drive_overlay.cpp
        src/proton_drive_overlay.h
    INSTALL_NAMESPACE "kf6/overlayicon"
)
target_link_libraries(proton_drive_overlay PRIVATE KF6::KIOCore Qt6::DBus)

# The three emblem states as hicolor emblems (the plugin references
# them by name: proton-drive-fm-synced / -syncing / -not-synced).
install(FILES
    ${CMAKE_CURRENT_SOURCE_DIR}/../resources/icons/file-manager/proton-drive-fm-synced.png
    ${CMAKE_CURRENT_SOURCE_DIR}/../resources/icons/file-manager/proton-drive-fm-syncing.png
    ${CMAKE_CURRENT_SOURCE_DIR}/../resources/icons/file-manager/proton-drive-fm-not-synced.png
    DESTINATION ${KDE_INSTALL_ICONDIR}/hicolor/32x32/emblems
)

# Tests: pure mapping/prefix logic plus a full DBus round trip against
# a mock status service on a private session bus (skipped when
# dbus-daemon is not installed). Run with `ctest --test-dir build`.
include(CTest)
if(BUILD_TESTING)
    find_package(Qt6 REQUIRED COMPONENTS Test)
    add_executable(proton_drive_overlay_test
        tests/test_overlay.cpp
        src/proton_drive_overlay.cpp
        src/proton_drive_overlay.h
    )
    target_include_directories(proton_drive_overlay_test PRIVATE src)
    target_link_libraries(proton_drive_overlay_test PRIVATE Qt6::Test Qt6::DBus KF6::KIOCore)
    add_test(NAME proton_drive_overlay COMMAND proton_drive_overlay_test)
endif()
