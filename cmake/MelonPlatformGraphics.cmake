# Modified by vii from komaruworld/mocktail. See README "About this fork".
# Copyright 2026 Melon Project Authors
# Licensed under the Apache License, Version 2.0.

include_guard(GLOBAL)

get_filename_component(MELON_PLATFORM_GRAPHICS_ROOT
  "${CMAKE_CURRENT_LIST_DIR}/.." ABSOLUTE
)

find_package(SDL3 3.4 REQUIRED CONFIG)
find_path(MELON_EGL_INCLUDE_DIR EGL/egl.h REQUIRED)
find_path(MELON_GLES3_INCLUDE_DIR GLES3/gl3.h REQUIRED)

set(MELON_WINDOW_ICON_PNG
  "${MELON_PLATFORM_GRAPHICS_ROOT}/packaging/icons/hicolor/256x256/apps/io.github.dissering.Melon.png"
)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
  "${MELON_WINDOW_ICON_PNG}"
)
file(READ "${MELON_WINDOW_ICON_PNG}" MELON_WINDOW_ICON_HEX HEX)
string(LENGTH "${MELON_WINDOW_ICON_HEX}" MELON_WINDOW_ICON_HEX_LENGTH)
set(MELON_WINDOW_ICON_BYTES "")
set(MELON_WINDOW_ICON_HEX_OFFSET 0)
set(MELON_WINDOW_ICON_COLUMN 0)
while(MELON_WINDOW_ICON_HEX_OFFSET LESS MELON_WINDOW_ICON_HEX_LENGTH)
  string(SUBSTRING "${MELON_WINDOW_ICON_HEX}"
    ${MELON_WINDOW_ICON_HEX_OFFSET} 2 MELON_WINDOW_ICON_BYTE
  )
  string(APPEND MELON_WINDOW_ICON_BYTES
    "0x${MELON_WINDOW_ICON_BYTE}, "
  )
  math(EXPR MELON_WINDOW_ICON_HEX_OFFSET
    "${MELON_WINDOW_ICON_HEX_OFFSET} + 2"
  )
  math(EXPR MELON_WINDOW_ICON_COLUMN
    "${MELON_WINDOW_ICON_COLUMN} + 1"
  )
  if(MELON_WINDOW_ICON_COLUMN EQUAL 12)
    string(APPEND MELON_WINDOW_ICON_BYTES "\n    ")
    set(MELON_WINDOW_ICON_COLUMN 0)
  endif()
endwhile()

set(MELON_PLATFORM_GENERATED_INCLUDE_DIR
  "${CMAKE_CURRENT_BINARY_DIR}/generated"
)
file(MAKE_DIRECTORY
  "${MELON_PLATFORM_GENERATED_INCLUDE_DIR}/melon/platform"
)
configure_file(
  "${MELON_PLATFORM_GRAPHICS_ROOT}/cmake/templates/sdl_window_icon_data.h.in"
  "${MELON_PLATFORM_GENERATED_INCLUDE_DIR}/melon/platform/sdl_window_icon_data.h"
  @ONLY
)

set(MELON_ANGLE_HEADERS_INCLUDE_DIR
  "${MELON_PLATFORM_GRAPHICS_ROOT}/third_party/angle_headers/include"
)
if(NOT EXISTS
    "${MELON_ANGLE_HEADERS_INCLUDE_DIR}/EGL/eglext_angle.h")
  message(FATAL_ERROR "pinned ANGLE EGL extension header is unavailable")
endif()
add_library(melon_angle_headers INTERFACE)
target_include_directories(melon_angle_headers SYSTEM INTERFACE
  "${MELON_ANGLE_HEADERS_INCLUDE_DIR}"
)
add_library(Melon::AngleHeaders ALIAS melon_angle_headers)

add_library(melon_platform_sdl STATIC
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/platform/sdl_application_metadata.cc
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/platform/sdl_display_refresh_capabilities.cc
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/platform/sdl_event_converter.cc
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/platform/sdl_gamepad_manager.cc
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/platform/sdl_text_clipboard.cc
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/platform/sdl_window_icon.cc
)
target_include_directories(melon_platform_sdl PUBLIC
  ${MELON_PLATFORM_GRAPHICS_ROOT}/include
)
target_include_directories(melon_platform_sdl PRIVATE
  ${MELON_PLATFORM_GENERATED_INCLUDE_DIR}
)
target_link_libraries(melon_platform_sdl PUBLIC SDL3::SDL3)
target_compile_features(melon_platform_sdl PUBLIC cxx_std_17)
target_compile_definitions(melon_platform_sdl PRIVATE
  MELON_PROJECT_VERSION="${PROJECT_VERSION}"
)
add_library(Melon::PlatformSdl ALIAS melon_platform_sdl)

add_library(melon_graphics_foundation STATIC
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/graphics/angle_probe.cc
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/graphics/bionic_egl_bridge.cc
)
target_include_directories(melon_graphics_foundation
  PUBLIC ${MELON_PLATFORM_GRAPHICS_ROOT}/include
  PRIVATE ${MELON_EGL_INCLUDE_DIR}
)
target_link_libraries(melon_graphics_foundation PRIVATE
  Melon::AngleHeaders
  ${CMAKE_DL_LIBS}
)
target_compile_features(melon_graphics_foundation PUBLIC cxx_std_17)
add_library(Melon::GraphicsFoundation ALIAS melon_graphics_foundation)

add_library(melon_gles_text_overlay STATIC
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/graphics/gles_text_overlay_compositor.cc
)
target_include_directories(melon_gles_text_overlay
  PUBLIC ${MELON_PLATFORM_GRAPHICS_ROOT}/include
  PRIVATE ${MELON_GLES3_INCLUDE_DIR}
)
target_link_libraries(melon_gles_text_overlay PUBLIC SDL3::SDL3)
target_compile_features(melon_gles_text_overlay PUBLIC cxx_std_17)
melon_apply_compile_options(melon_gles_text_overlay)
add_library(Melon::GlesTextOverlay ALIAS melon_gles_text_overlay)

add_library(melon_sdl_vulkan_wsi STATIC
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/graphics/sdl_vulkan_wsi.cc
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/graphics/android_vulkan_wsi_adapter.cc
  ${MELON_PLATFORM_GRAPHICS_ROOT}/src/graphics/present_mode_policy.cc
)
set_target_properties(melon_sdl_vulkan_wsi PROPERTIES
  POSITION_INDEPENDENT_CODE ON
)
target_include_directories(melon_sdl_vulkan_wsi PUBLIC
  ${MELON_PLATFORM_GRAPHICS_ROOT}/include
)
target_link_libraries(melon_sdl_vulkan_wsi PUBLIC SDL3::SDL3)
target_link_libraries(melon_sdl_vulkan_wsi PUBLIC Vulkan::Headers)
target_compile_features(melon_sdl_vulkan_wsi PUBLIC cxx_std_17)
add_library(Melon::SdlVulkanWsi ALIAS melon_sdl_vulkan_wsi)

if(BUILD_TESTING AND TARGET GTest::gtest_main)
  add_executable(gles_text_overlay_compositor_test
    ${MELON_PLATFORM_GRAPHICS_ROOT}/tests/gles_text_overlay_compositor_test.cc
  )
  target_include_directories(gles_text_overlay_compositor_test PRIVATE
    ${MELON_GLES3_INCLUDE_DIR}
  )
  target_link_libraries(gles_text_overlay_compositor_test PRIVATE
    Melon::GlesTextOverlay
    GTest::gtest_main
  )
  add_executable(bionic_egl_bridge_test
    ${MELON_PLATFORM_GRAPHICS_ROOT}/tests/bionic_egl_bridge_test.cc
  )
  target_link_libraries(bionic_egl_bridge_test PRIVATE
    Melon::GraphicsFoundation
    GTest::gtest_main
  )
  add_dependencies(bionic_egl_bridge_test stub_egl)

  add_executable(platform_graphics_foundation_test
    ${MELON_PLATFORM_GRAPHICS_ROOT}/tests/platform_graphics_foundation_test.cc
  )
  add_executable(display_refresh_capabilities_test
    ${MELON_PLATFORM_GRAPHICS_ROOT}/tests/display_refresh_capabilities_test.cc
  )
  add_executable(present_mode_policy_test
    ${MELON_PLATFORM_GRAPHICS_ROOT}/tests/present_mode_policy_test.cc
  )
  target_link_libraries(present_mode_policy_test PRIVATE
    Melon::SdlVulkanWsi
    GTest::gtest_main
  )
  target_link_libraries(display_refresh_capabilities_test PRIVATE
    Melon::PlatformSdl
    GTest::gtest_main
  )
  target_link_libraries(platform_graphics_foundation_test PRIVATE
    Melon::PlatformSdl
    Melon::GraphicsFoundation
    Melon::SdlVulkanWsi
    GTest::gtest_main
  )
  include(GoogleTest)
  gtest_discover_tests(gles_text_overlay_compositor_test)
  gtest_discover_tests(bionic_egl_bridge_test)
  gtest_discover_tests(platform_graphics_foundation_test)
  gtest_discover_tests(display_refresh_capabilities_test)
  gtest_discover_tests(present_mode_policy_test)
endif()
