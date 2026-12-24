# Copyright 2026 Melon Project Authors
# Licensed under the Apache License, Version 2.0.

include_guard(GLOBAL)

find_package(PkgConfig REQUIRED)
pkg_check_modules(UTF8PROC REQUIRED IMPORTED_TARGET libutf8proc)
find_package(SDL3_ttf REQUIRED CONFIG)
pkg_check_modules(FONTCONFIG REQUIRED IMPORTED_TARGET fontconfig)

get_filename_component(MELON_INPUT_ROOT "${CMAKE_CURRENT_LIST_DIR}/.."
  ABSOLUTE
)

add_library(melon_input_runtime STATIC
  ${MELON_INPUT_ROOT}/src/runtime/hud_font.cc
  ${MELON_INPUT_ROOT}/src/runtime/hud_panel_layers.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_gamepad_input.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_input_native_adapter.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_input_router.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_native_text_box_info_reader.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_text_display_state.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_text_editor.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_text_font_resolver.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_text_surface_overlay.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_window_input_runtime.cc
  ${MELON_INPUT_ROOT}/src/runtime/roblox_xr_controller_input.cc
  ${MELON_INPUT_ROOT}/src/runtime/server_info_overlay.cc
  ${MELON_INPUT_ROOT}/src/runtime/stun_ping.cc
  ${MELON_INPUT_ROOT}/src/runtime/server_monitor.cc
  ${MELON_INPUT_ROOT}/src/runtime/server_history_recorder.cc
)
add_library(Melon::InputRuntime ALIAS melon_input_runtime)
target_include_directories(melon_input_runtime PUBLIC
  ${MELON_INPUT_ROOT}/include
)
target_include_directories(melon_input_runtime PRIVATE
  ${MELON_INPUT_ROOT}/src
)
target_link_libraries(melon_input_runtime PUBLIC
  Melon::PlatformSdl
  Melon::Runtime
  Melon::VR
  melon_window
  PkgConfig::UTF8PROC
  PRIVATE
    PkgConfig::FONTCONFIG
    SDL3_ttf::SDL3_ttf
    nlohmann_json::nlohmann_json
    ${CMAKE_DL_LIBS}
    melon_compat
    stub_log
)
target_compile_features(melon_input_runtime PUBLIC cxx_std_17)
melon_apply_compile_options(melon_input_runtime)

if(BUILD_TESTING AND TARGET GTest::gtest_main)
  add_executable(roblox_input_router_test
    ${MELON_INPUT_ROOT}/tests/roblox_gamepad_input_test.cc
    ${MELON_INPUT_ROOT}/tests/roblox_input_router_test.cc
    ${MELON_INPUT_ROOT}/tests/roblox_xr_controller_input_test.cc
  )
  target_link_libraries(roblox_input_router_test PRIVATE
    Melon::InputRuntime
    GTest::gtest_main
  )
  melon_apply_compile_options(roblox_input_router_test)

  add_executable(roblox_text_editor_test
    ${MELON_INPUT_ROOT}/tests/roblox_text_editor_test.cc
  )
  target_link_libraries(roblox_text_editor_test PRIVATE
    Melon::InputRuntime
    GTest::gtest_main
  )
  melon_apply_compile_options(roblox_text_editor_test)

  add_executable(roblox_text_display_state_test
    ${MELON_INPUT_ROOT}/tests/roblox_text_display_state_test.cc
  )
  target_link_libraries(roblox_text_display_state_test PRIVATE
    Melon::InputRuntime
    GTest::gtest_main
  )
  melon_apply_compile_options(roblox_text_display_state_test)

  add_executable(roblox_text_font_resolver_test
    ${MELON_INPUT_ROOT}/tests/roblox_text_font_resolver_test.cc
  )
  target_link_libraries(roblox_text_font_resolver_test PRIVATE
    Melon::InputRuntime
    GTest::gtest_main
  )
  melon_apply_compile_options(roblox_text_font_resolver_test)

  add_executable(roblox_input_native_adapter_test
    ${MELON_INPUT_ROOT}/tests/roblox_input_native_adapter_test.cc
  )
  target_link_libraries(roblox_input_native_adapter_test PRIVATE
    Melon::InputRuntime
    Melon::LegacyJni
    GTest::gtest_main
  )
  melon_apply_compile_options(roblox_input_native_adapter_test)

  add_executable(roblox_native_text_box_info_reader_test
    ${MELON_INPUT_ROOT}/tests/roblox_native_text_box_info_reader_test.cc
  )
  target_link_libraries(roblox_native_text_box_info_reader_test PRIVATE
    Melon::InputRuntime
    Melon::LegacyJni
    GTest::gtest_main
  )
  melon_apply_compile_options(roblox_native_text_box_info_reader_test)

  include(GoogleTest)
  gtest_discover_tests(roblox_input_router_test)
  gtest_discover_tests(roblox_text_editor_test)
  gtest_discover_tests(roblox_text_display_state_test)
  gtest_discover_tests(roblox_text_font_resolver_test)
  gtest_discover_tests(roblox_input_native_adapter_test)
  gtest_discover_tests(roblox_native_text_box_info_reader_test)
endif()
