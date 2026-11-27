cmake_minimum_required(VERSION 3.20)
project(kfile-helper LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

find_package(Qt6 6.4 REQUIRED COMPONENTS Widgets DBus)
find_package(KF6KIO REQUIRED)

include(GNUInstallDirs)

add_executable(kfile-helper kfile-helper.cpp)
target_link_libraries(kfile-helper PRIVATE
    Qt6::Widgets
    Qt6::DBus
    KF6::KIOFileWidgets
    KF6::KIOWidgets
)

install(TARGETS kfile-helper RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})
