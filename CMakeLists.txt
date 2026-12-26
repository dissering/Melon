# Modified by vii. See README credits.
# Copyright 2026 Melon Project Authors
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0

cmake_minimum_required(VERSION 3.20)
project(Melon
  VERSION 0.7.3
  DESCRIPTION "Android Roblox compatibility runtime for Linux"
  LANGUAGES CXX
)

include(GNUInstallDirs)
find_package(Threads REQUIRED)

set(MELON_BUILD_GIT_COMMIT "unknown")
set(MELON_BUILD_GIT_DIRTY "unknown")
# Commits since the latest release tag; stays unknown without tags, as in a shallow clone.
set(MELON_BUILD_REVISION "unknown")
find_package(Git QUIET)
if(Git_FOUND AND EXISTS "${CMAKE_SOURCE_DIR}/.git")
  execute_process(
    COMMAND "${GIT_EXECUTABLE}" rev-parse --short=12 HEAD
    WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
    RESULT_VARIABLE MELON_GIT_REV_PARSE_RESULT
    OUTPUT_VARIABLE MELON_GIT_REV_PARSE_OUTPUT
    OUTPUT_STRIP_TRAILING_WHITESPACE
    ERROR_QUIET
  )
  if(MELON_GIT_REV_PARSE_RESULT EQUAL 0 AND
     MELON_GIT_REV_PARSE_OUTPUT MATCHES "^[0-9a-fA-F]+$")
    string(TOLOWER "${MELON_GIT_REV_PARSE_OUTPUT}"
      MELON_BUILD_GIT_COMMIT)
    execute_process(
      COMMAND "${GIT_EXECUTABLE}" describe --tags --long --match "v[0-9]*"
      WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
      RESULT_VARIABLE MELON_GIT_DESCRIBE_RESULT
      OUTPUT_VARIABLE MELON_GIT_DESCRIBE_OUTPUT
      OUTPUT_STRIP_TRAILING_WHITESPACE
      ERROR_QUIET
    )
    if(MELON_GIT_DESCRIBE_RESULT EQUAL 0 AND
       MELON_GIT_DESCRIBE_OUTPUT MATCHES "-([0-9]+)-g[0-9a-f]+$")
      set(MELON_BUILD_REVISION "${CMAKE_MATCH_1}")
    endif()
    execute_process(
      COMMAND "${GIT_EXECUTABLE}" status --porcelain --untracked-files=normal
      WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
      RESULT_VARIABLE MELON_GIT_STATUS_RESULT
      OUTPUT_VARIABLE MELON_GIT_STATUS_OUTPUT
      OUTPUT_STRIP_TRAILING_WHITESPACE
      ERROR_QUIET
    )
    if(MELON_GIT_STATUS_RESULT EQUAL 0)
      if(MELON_GIT_STATUS_OUTPUT STREQUAL "")
        set(MELON_BUILD_GIT_DIRTY "false")
      else()
        set(MELON_BUILD_GIT_DIRTY "true")
      endif()
    endif()
  endif()
endif()

# Unique build version: the base version plus the git commit hash, e.g.
# 0.7.3+g5bb3147. Every build gets its own version string, and the base
# version still parses as X.Y.Z for update comparisons.
set(MELON_VERSION "${PROJECT_VERSION}")
if(MELON_BUILD_GIT_COMMIT MATCHES "^[0-9a-f]+$")
  string(SUBSTRING "${MELON_BUILD_GIT_COMMIT}" 0 7 MELON_BUILD_GIT_SHORT)
  set(MELON_VERSION "${PROJECT_VERSION}+g${MELON_BUILD_GIT_SHORT}")
endif()
message(STATUS "Melon version: ${MELON_VERSION}")

set(MELON_DEFAULT_COMPATIBILITY_MANIFEST
  "${CMAKE_SOURCE_DIR}/config/roblox_compatibility.json"
  CACHE FILEPATH
  "Fallback compatibility manifest used outside an installed runtime"
)
set(MELON_DEFAULT_SIGNING_TRUST_MANIFEST
  "${CMAKE_SOURCE_DIR}/config/roblox_signing_certificates.json"
  CACHE FILEPATH
  "Fallback signing trust manifest used outside an installed runtime"
)
set(MELON_DISCORD_APPLICATION_ID "1549428231927500843" CACHE STRING
  "Discord application ID baked into Melon Rich Presence releases"
)
string(LENGTH "${MELON_DISCORD_APPLICATION_ID}"
  MELON_DISCORD_APPLICATION_ID_LENGTH)
if(NOT MELON_DISCORD_APPLICATION_ID STREQUAL "" AND
   (NOT MELON_DISCORD_APPLICATION_ID MATCHES "^[0-9]+$" OR
    MELON_DISCORD_APPLICATION_ID_LENGTH LESS 17 OR
    MELON_DISCORD_APPLICATION_ID_LENGTH GREATER 20))
  message(FATAL_ERROR
    "MELON_DISCORD_APPLICATION_ID must be empty or a Discord snowflake")
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

# Per target, so vendored code keeps its own exception and warning flags.
add_library(melon_compile_options INTERFACE)
target_compile_options(melon_compile_options INTERFACE
  "$<$<COMPILE_LANGUAGE:CXX>:-Wall;-Wextra;-Wpedantic;-Wno-unused-parameter;-fno-exceptions;-g>"
)

function(melon_apply_compile_options target_name)
  target_link_libraries(${target_name} PRIVATE melon_compile_options)
endfunction()

add_subdirectory(third_party/mcpelauncher-linker)
if(CMAKE_CXX_COMPILER_ID STREQUAL "GNU")
  target_compile_options(linker PRIVATE -w)
endif()

set(VULKAN_HEADERS_ENABLE_TESTS OFF CACHE BOOL
  "Build Khronos Vulkan-Headers tests" FORCE)
set(VULKAN_HEADERS_ENABLE_INSTALL OFF CACHE BOOL
  "Install vendored Vulkan-Headers" FORCE)
add_subdirectory(third_party/Vulkan-Headers EXCLUDE_FROM_ALL)

include(${CMAKE_SOURCE_DIR}/cmake/MelonVR.cmake)


find_package(OpenSSL REQUIRED)

include(${CMAKE_SOURCE_DIR}/cmake/MelonPlatformGraphics.cmake)
foreach(foundation_target IN ITEMS
    melon_platform_sdl
    melon_graphics_foundation
    melon_sdl_vulkan_wsi)
  melon_apply_compile_options(${foundation_target})
endforeach()
foreach(graphics_test_target IN ITEMS
    bionic_egl_bridge_test
    platform_graphics_foundation_test)
  if(TARGET ${graphics_test_target})
    melon_apply_compile_options(${graphics_test_target})
  endif()
endforeach()

include(${CMAKE_SOURCE_DIR}/cmake/MelonAudio.cmake)
foreach(audio_target IN ITEMS
    melon_audio_core
    melon_audio_sdl
    melon_audio_fmod_java_runtime
    melon_fmod_jni_audio_bridge
    melon_audio_opensl_adapter
    melon_opensles)
  melon_apply_compile_options(${audio_target})
endforeach()
if(CMAKE_CXX_COMPILER_ID STREQUAL "GNU" AND
   CMAKE_CXX_COMPILER_VERSION VERSION_GREATER_EQUAL 16)
  # GCC 16 reports a false array-bounds warning in this translation unit.
  target_compile_options(melon_audio_opensl_adapter PRIVATE
    -Wno-array-bounds
  )
endif()
if(TARGET audio_foundation_test)
  melon_apply_compile_options(audio_foundation_test)
endif()
if(TARGET opensl_playback_runtime_test)
  melon_apply_compile_options(opensl_playback_runtime_test)
endif()
if(TARGET fmod_java_audio_runtime_test)
  melon_apply_compile_options(fmod_java_audio_runtime_test)
endif()
if(TARGET fmod_jni_audio_bridge_test)
  melon_apply_compile_options(fmod_jni_audio_bridge_test)
endif()

include(${CMAKE_SOURCE_DIR}/cmake/MelonElfCompatibility.cmake)

# Bionic stdio symbols must exist before the linker target.
add_library(melon_bionic_stdio_runtime STATIC
  src/compat/bionic_stdio_runtime.cc
)
add_library(Melon::BionicStdio ALIAS melon_bionic_stdio_runtime)
target_include_directories(melon_bionic_stdio_runtime PUBLIC include)
melon_apply_compile_options(melon_bionic_stdio_runtime)

find_package(CURL REQUIRED)
find_package(nlohmann_json CONFIG REQUIRED)
find_package(PkgConfig REQUIRED)
pkg_check_modules(LIBYAML REQUIRED IMPORTED_TARGET yaml-0.1)
pkg_check_modules(CAPSTONE REQUIRED IMPORTED_TARGET capstone)
pkg_check_modules(GIO REQUIRED IMPORTED_TARGET gio-2.0)
pkg_check_modules(LIBPNG REQUIRED IMPORTED_TARGET libpng)
pkg_check_modules(LIBSECRET QUIET IMPORTED_TARGET libsecret-1)
pkg_check_modules(GTK4 REQUIRED IMPORTED_TARGET gtk4)
pkg_check_modules(LIBADWAITA REQUIRED IMPORTED_TARGET "libadwaita-1>=1.6")
pkg_check_modules(WEBKITGTK6 REQUIRED IMPORTED_TARGET webkitgtk-6.0)

add_library(melon_update STATIC
  src/update/android_manifest.cc
  src/update/apk_bundle.cc
  src/update/apk_provider.cc
  src/update/apk_signature.cc
  src/update/apkpure_provider.cc
  src/update/github_provider.cc
  src/update/background_update_process.cc
  src/update/candidate_approval.cc
  src/update/compatibility_catalog.cc
  src/update/file_lock.cc
  src/update/http_download.cc
  src/update/host_abi_deriver.cc
  src/update/melon_install_method.cc
  src/update/melon_release.cc
  src/update/melon_self_update.cc
  src/update/payload_integrity.cc
  src/update/payload_store.cc
  src/update/pinned_apk_provider.cc
  src/update/readiness_canary.cc
  src/update/roblox_update_offer.cc
  src/update/state_file.cc
  src/update/unsafe_latest_runner.cc
  src/update/update_config.cc
  src/update/update_coordinator.cc
  src/update/zip_archive.cc
)
add_library(Melon::Update ALIAS melon_update)
target_include_directories(melon_update PUBLIC include)
target_link_libraries(melon_update PUBLIC
  Melon::Compat
  OpenSSL::Crypto
  PkgConfig::LIBYAML
  PkgConfig::CAPSTONE
  nlohmann_json::nlohmann_json
  Threads::Threads
)
melon_apply_compile_options(melon_update)

set(MELON_RELEASE_KEY
  "${PROJECT_SOURCE_DIR}/packaging/release/melon-release.pub" CACHE FILEPATH
  "Ed25519 public key (PEM) that signs each release's SHA256SUMS; without it Melon cannot update itself")
set(_melon_release_key "")
if(EXISTS "${MELON_RELEASE_KEY}")
  file(READ "${MELON_RELEASE_KEY}" _melon_release_key)
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
    "${MELON_RELEASE_KEY}")
else()
  message(STATUS "Melon: no release key at ${MELON_RELEASE_KEY}; Melon updates are off in this build")
endif()
file(CONFIGURE OUTPUT "${CMAKE_CURRENT_BINARY_DIR}/generated/melon_release_key.h"
  CONTENT "#pragma once\ninline constexpr char kMelonReleasePublicKey[] = R\"key(@_melon_release_key@)key\";\n"
  @ONLY)

add_executable(melon_updater src/update/main.cc)
target_link_libraries(melon_updater PRIVATE Melon::Update)
target_include_directories(melon_updater PRIVATE
  "${CMAKE_CURRENT_BINARY_DIR}/generated")
target_compile_definitions(melon_updater PRIVATE
  "MELON_PROJECT_VERSION=\"${MELON_VERSION}\""
  "MELON_DEFAULT_COMPATIBILITY_MANIFEST=\"${MELON_DEFAULT_COMPATIBILITY_MANIFEST}\""
  "MELON_DEFAULT_SIGNING_TRUST_MANIFEST=\"${MELON_DEFAULT_SIGNING_TRUST_MANIFEST}\""
)
melon_apply_compile_options(melon_updater)

add_library(melon_legacy_jnivm STATIC
  src/jnivm/jnivm.cc
  src/jnivm/jni_references.cc
  src/jnivm/jni_fields.cc
  src/jnivm/jni_strings.cc
  src/jnivm/jni_method_names.cc
)
add_library(Melon::LegacyJni ALIAS melon_legacy_jnivm)
target_include_directories(melon_legacy_jnivm PUBLIC include)
melon_apply_compile_options(melon_legacy_jnivm)
# A JDK is not required for these ABI-only headers.
set(MELON_JNI_INCLUDE_DIRS
  ${CMAKE_SOURCE_DIR}/third_party/jni/include
)
target_include_directories(melon_legacy_jnivm PUBLIC
  ${MELON_JNI_INCLUDE_DIRS}
)

add_library(melon_runtime STATIC
  src/runtime/command_line.cc
  src/runtime/crash_report_policy.cc
  src/runtime/discord_rpc.cc
  src/runtime/https_json.cc
  src/runtime/place_cache.cc
  src/runtime/place_metadata.cc
  src/runtime/roblox_share_link.cc
  src/runtime/server_status.cc
  src/runtime/roblox_universe.cc
  src/runtime/linuxulator_alsa.cc
  src/runtime/linuxulator_home.cc
  src/runtime/device_profile.cc
  src/runtime/engine_pump_rest.cc
  src/runtime/environment.cc
  src/runtime/external_launch_broker.cc
  src/runtime/frame_rate_policy.cc
  src/runtime/ca_bundle_client_settings.cc
  src/runtime/roblox_cache.cc
  src/runtime/android_device_id.cc
  src/runtime/game_mode.cc
  src/runtime/game_session_coordinator.cc
  src/runtime/graphics_launch_policy.cc
  src/runtime/http_client_policy.cc
  src/runtime/memory_limit.cc
  src/runtime/owned_pthread.cc
  src/runtime/performance_policy.cc
  src/runtime/json_file.cc
  src/runtime/platform_cache_migration.cc
  src/runtime/roblox_desktop_app_policy.cc
  src/runtime/roblox_app_lifecycle.cc
  src/runtime/roblox_browser_service_bridge.cc
  src/runtime/roblox_capability_resolver.cc
  src/runtime/roblox_experience_launch_bridge.cc
  src/runtime/roblox_launch_uri.cc
  src/runtime/roblox_presence_resolver.cc
  src/runtime/roblox_cookie_store.cc
  src/runtime/roblox_game_session_native_adapter.cc
  src/runtime/desktop_notification.cc
  src/runtime/appimage_menu_entry.cc
  src/runtime/roblox_store_purchase.cc
  src/runtime/roblox_web_view_bridge.cc
  src/runtime/roblox_permissions_bridge.cc
  src/runtime/roblox_account_bridge.cc
  src/runtime/roblox_app_storage.cc
  src/runtime/roblox_cookie_jar.cc
  src/runtime/roblox_message_bus_request_bridge.cc
  src/runtime/roblox_call_protocol_bridge.cc
  src/runtime/roblox_haptic_protocol_bridge.cc
  src/runtime/payload_update_preflight.cc
  src/runtime/process_launch_policy.cc
  src/runtime/process_diagnostics.cc
  src/runtime/asset_overlay_names.cc
  src/runtime/custom_font.cc
  src/runtime/roblox_code_patch.cc
  src/runtime/roblox_cursor_hook.cc
  src/runtime/roblox_http_failure_body_hook.cc
  src/platform/log_redaction.cc
  src/runtime/roblox_mouse_behavior_query.cc
  src/runtime/runtime_config.cc
  src/runtime/runtime_config_bootstrap.cc
  src/runtime/runtime_config_editor.cc
  src/runtime/runtime_config_store.cc
  src/runtime/runtime_config_file.cc
  src/runtime/runtime_paths.cc
  src/runtime/running_instance.cc
  src/runtime/server_info.cc
  src/runtime/server_locations.cc
  src/runtime/server_history.cc
  src/runtime/launcher.cc
  src/runtime/live_config.cc
  src/runtime/session_log.cc
  src/runtime/single_instance_lock.cc
  src/runtime/software_rendering.cc
  src/runtime/launch_program.cc
  src/runtime/supported_launch_policy.cc
  src/runtime/support_bundle.cc
  src/runtime/system_proxy.cc
  src/runtime/texture_memory_policy.cc
  src/runtime/device_memory_profile.cc
  src/runtime/instance_profiles.cc
)
add_library(Melon::Runtime ALIAS melon_runtime)
target_include_directories(melon_runtime PUBLIC include)
target_include_directories(melon_runtime PUBLIC
  ${MELON_JNI_INCLUDE_DIRS}
)
target_compile_definitions(melon_runtime PRIVATE
  "MELON_DISCORD_APPLICATION_ID=\"${MELON_DISCORD_APPLICATION_ID}\""
  "MELON_INSTALL_LIBDIR=\"${CMAKE_INSTALL_LIBDIR}\""
)
set_property(SOURCE src/runtime/session_log.cc APPEND PROPERTY
  COMPILE_DEFINITIONS
  "MELON_PROJECT_VERSION=\"${MELON_VERSION}\""
  "MELON_BUILD_GIT_COMMIT=\"${MELON_BUILD_GIT_COMMIT}\""
  "MELON_BUILD_REVISION=\"${MELON_BUILD_REVISION}\""
  "MELON_BUILD_GIT_DIRTY=\"${MELON_BUILD_GIT_DIRTY}\""
  "MELON_BUILD_TYPE=\"$<CONFIG>\""
  "MELON_BUILD_COMPILER_ID=\"${CMAKE_CXX_COMPILER_ID}\""
  "MELON_BUILD_COMPILER_VERSION=\"${CMAKE_CXX_COMPILER_VERSION}\""
  "MELON_BUILD_TARGET_SYSTEM=\"${CMAKE_SYSTEM_NAME}\""
  "MELON_BUILD_TARGET_PROCESSOR=\"${CMAKE_SYSTEM_PROCESSOR}\""
)
melon_apply_compile_options(melon_runtime)
if(CMAKE_CXX_COMPILER_ID STREQUAL "GNU" AND
   CMAKE_CXX_COMPILER_VERSION VERSION_GREATER_EQUAL 16)
  # GCC 16 reports a false array-bounds warning in nlohmann::json::dump().
  set_property(SOURCE src/runtime/roblox_launch_uri.cc APPEND PROPERTY
    COMPILE_OPTIONS -Wno-array-bounds
  )
endif()
find_program(MELON_CARGO NAMES cargo)
if(NOT MELON_CARGO)
  message(FATAL_ERROR "cargo is required to build crates/single-instance-lock (install Rust)")
endif()
set(MELON_LOCK_LIB
    "${CMAKE_BINARY_DIR}/single-instance-lock-rust/libsingle_instance_lock.a")
add_custom_command(
  OUTPUT "${MELON_LOCK_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/single-instance-lock-rust/target"
          "${MELON_CARGO}" build --release --offline
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/single-instance-lock/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/single-instance-lock-rust/target/release/libsingle_instance_lock.a"
          "${MELON_LOCK_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/single-instance-lock/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/single-instance-lock/Cargo.toml"
  VERBATIM)
add_custom_target(melon_single_instance_lock_rust DEPENDS "${MELON_LOCK_LIB}")
add_dependencies(melon_runtime melon_single_instance_lock_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_LOCK_LIB}")
set(MELON_FPS_LIB
    "${CMAKE_BINARY_DIR}/frame-rate-policy-rust/libframe_rate_policy.a")
add_custom_command(
  OUTPUT "${MELON_FPS_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/frame-rate-policy-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/frame-rate-policy/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/frame-rate-policy-rust/target/release/libframe_rate_policy.a"
          "${MELON_FPS_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/frame-rate-policy/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/frame-rate-policy/Cargo.toml"
  VERBATIM)
add_custom_target(melon_frame_rate_policy_rust DEPENDS "${MELON_FPS_LIB}")
add_dependencies(melon_runtime melon_frame_rate_policy_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_FPS_LIB}")
set(MELON_PERF_LIB
    "${CMAKE_BINARY_DIR}/performance-policy-rust/libperformance_policy.a")
add_custom_command(
  OUTPUT "${MELON_PERF_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/performance-policy-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/performance-policy/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/performance-policy-rust/target/release/libperformance_policy.a"
          "${MELON_PERF_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/performance-policy/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/performance-policy/Cargo.toml"
  VERBATIM)
add_custom_target(melon_performance_policy_rust DEPENDS "${MELON_PERF_LIB}")
add_dependencies(melon_runtime melon_performance_policy_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_PERF_LIB}")
set(MELON_CS_LIB
    "${CMAKE_BINARY_DIR}/client-settings-policies-rust/libclient_settings_policies.a")
add_custom_command(
  OUTPUT "${MELON_CS_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/client-settings-policies-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/client-settings-policies/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/client-settings-policies-rust/target/release/libclient_settings_policies.a"
          "${MELON_CS_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/client-settings-policies/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/client-settings-policies/Cargo.toml"
  VERBATIM)
add_custom_target(melon_client_settings_policies_rust DEPENDS "${MELON_CS_LIB}")
add_dependencies(melon_runtime melon_client_settings_policies_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_CS_LIB}")
set(MELON_STATE_LIB
    "${CMAKE_BINARY_DIR}/update-state-rust/libupdate_state.a")
add_custom_command(
  OUTPUT "${MELON_STATE_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/update-state-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/update-state/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/update-state-rust/target/release/libupdate_state.a"
          "${MELON_STATE_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/update-state/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/update-state/Cargo.toml"
  VERBATIM)
add_custom_target(melon_update_state_rust DEPENDS "${MELON_STATE_LIB}")
add_dependencies(melon_update melon_update_state_rust)
target_link_libraries(melon_update PRIVATE "${MELON_STATE_LIB}")
set(MELON_REL_LIB
    "${CMAKE_BINARY_DIR}/melon-release-rust/libmelon_release.a")
add_custom_command(
  OUTPUT "${MELON_REL_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/melon-release-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/melon-release/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/melon-release-rust/target/release/libmelon_release.a"
          "${MELON_REL_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/melon-release/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/melon-release/Cargo.toml"
  VERBATIM)
add_custom_target(melon_release_rust DEPENDS "${MELON_REL_LIB}")
add_dependencies(melon_update melon_release_rust)
target_link_libraries(melon_update PRIVATE "${MELON_REL_LIB}")
set(MELON_GHP_LIB
    "${CMAKE_BINARY_DIR}/github-provider-rust/libgithub_provider.a")
add_custom_command(
  OUTPUT "${MELON_GHP_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/github-provider-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/github-provider/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/github-provider-rust/target/release/libgithub_provider.a"
          "${MELON_GHP_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/github-provider/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/github-provider/Cargo.toml"
  VERBATIM)
add_custom_target(melon_github_provider_rust DEPENDS "${MELON_GHP_LIB}")
add_dependencies(melon_update melon_github_provider_rust)
target_link_libraries(melon_update PRIVATE "${MELON_GHP_LIB}")
set(MELON_PIN_LIB
    "${CMAKE_BINARY_DIR}/pinned-provider-rust/libpinned_provider.a")
add_custom_command(
  OUTPUT "${MELON_PIN_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/pinned-provider-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/pinned-provider/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/pinned-provider-rust/target/release/libpinned_provider.a"
          "${MELON_PIN_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/pinned-provider/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/pinned-provider/Cargo.toml"
  VERBATIM)
add_custom_target(melon_pinned_provider_rust DEPENDS "${MELON_PIN_LIB}")
add_dependencies(melon_update melon_pinned_provider_rust)
target_link_libraries(melon_update PRIVATE "${MELON_PIN_LIB}")
set(MELON_APK_LIB
    "${CMAKE_BINARY_DIR}/apkpure-provider-rust/libapkpure_provider.a")
add_custom_command(
  OUTPUT "${MELON_APK_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/apkpure-provider-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/apkpure-provider/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/apkpure-provider-rust/target/release/libapkpure_provider.a"
          "${MELON_APK_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/apkpure-provider/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/apkpure-provider/Cargo.toml"
  VERBATIM)
add_custom_target(melon_apkpure_provider_rust DEPENDS "${MELON_APK_LIB}")
add_dependencies(melon_update melon_apkpure_provider_rust)
target_link_libraries(melon_update PRIVATE "${MELON_APK_LIB}")
set(MELON_PI_LIB
    "${CMAKE_BINARY_DIR}/payload-integrity-rust/libpayload_integrity.a")
add_custom_command(
  OUTPUT "${MELON_PI_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/payload-integrity-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/payload-integrity/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/payload-integrity-rust/target/release/libpayload_integrity.a"
          "${MELON_PI_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/payload-integrity/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/payload-integrity/Cargo.toml"
  VERBATIM)
add_custom_target(melon_payload_integrity_rust DEPENDS "${MELON_PI_LIB}")
add_dependencies(melon_update melon_payload_integrity_rust)
target_link_libraries(melon_update PRIVATE "${MELON_PI_LIB}")
set(MELON_ZIP_LIB
    "${CMAKE_BINARY_DIR}/zip-archive-rust/libzip_archive.a")
add_custom_command(
  OUTPUT "${MELON_ZIP_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/zip-archive-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/zip-archive/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/zip-archive-rust/target/release/libzip_archive.a"
          "${MELON_ZIP_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/zip-archive/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/zip-archive/Cargo.toml"
  VERBATIM)
add_custom_target(melon_zip_archive_rust DEPENDS "${MELON_ZIP_LIB}")
add_dependencies(melon_update melon_zip_archive_rust)
target_link_libraries(melon_update PRIVATE "${MELON_ZIP_LIB}")
set(MELON_HTTP_LIB
    "${CMAKE_BINARY_DIR}/http-download-rust/libhttp_download.a")
add_custom_command(
  OUTPUT "${MELON_HTTP_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/http-download-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/http-download/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/http-download-rust/target/release/libhttp_download.a"
          "${MELON_HTTP_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/http-download/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/http-download/Cargo.toml"
          "${CMAKE_SOURCE_DIR}/crates/http-download/build.rs"
  VERBATIM)
add_custom_target(melon_http_download_rust DEPENDS "${MELON_HTTP_LIB}")
add_dependencies(melon_update melon_http_download_rust)
target_link_libraries(melon_update PRIVATE "${MELON_HTTP_LIB}")
set(MELON_UL_LIB
    "${CMAKE_BINARY_DIR}/unsafe-latest-runner-rust/libunsafe_latest_runner.a")
add_custom_command(
  OUTPUT "${MELON_UL_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/unsafe-latest-runner-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/unsafe-latest-runner/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/unsafe-latest-runner-rust/target/release/libunsafe_latest_runner.a"
          "${MELON_UL_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/unsafe-latest-runner/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/unsafe-latest-runner/Cargo.toml"
  VERBATIM)
add_custom_target(melon_unsafe_latest_runner_rust DEPENDS "${MELON_UL_LIB}")
add_dependencies(melon_update melon_unsafe_latest_runner_rust)
target_link_libraries(melon_update PRIVATE "${MELON_UL_LIB}")
set(MELON_UM_LIB
    "${CMAKE_BINARY_DIR}/update-misc-rust/libupdate_misc.a")
add_custom_command(
  OUTPUT "${MELON_UM_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/update-misc-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/update-misc/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/update-misc-rust/target/release/libupdate_misc.a"
          "${MELON_UM_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/update-misc/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/update-misc/Cargo.toml"
  VERBATIM)
add_custom_target(melon_update_misc_rust DEPENDS "${MELON_UM_LIB}")
add_dependencies(melon_update melon_update_misc_rust)
target_link_libraries(melon_update PRIVATE "${MELON_UM_LIB}")
set(MELON_AM_LIB
    "${CMAKE_BINARY_DIR}/android-manifest-rust/libandroid_manifest.a")
add_custom_command(
  OUTPUT "${MELON_AM_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/android-manifest-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/android-manifest/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/android-manifest-rust/target/release/libandroid_manifest.a"
          "${MELON_AM_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/android-manifest/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/android-manifest/Cargo.toml"
  VERBATIM)
add_custom_target(melon_android_manifest_rust DEPENDS "${MELON_AM_LIB}")
add_dependencies(melon_update melon_android_manifest_rust)
target_link_libraries(melon_update PRIVATE "${MELON_AM_LIB}")
set(MELON_CA_LIB
    "${CMAKE_BINARY_DIR}/candidate-approval-rust/libcandidate_approval.a")
add_custom_command(
  OUTPUT "${MELON_CA_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/candidate-approval-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/candidate-approval/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/candidate-approval-rust/target/release/libcandidate_approval.a"
          "${MELON_CA_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/candidate-approval/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/candidate-approval/Cargo.toml"
  VERBATIM)
add_custom_target(melon_candidate_approval_rust DEPENDS "${MELON_CA_LIB}")
add_dependencies(melon_update melon_candidate_approval_rust)
target_link_libraries(melon_update PRIVATE "${MELON_CA_LIB}")
set(MELON_RC_LIB2
    "${CMAKE_BINARY_DIR}/readiness-canary-rust/libreadiness_canary.a")
add_custom_command(
  OUTPUT "${MELON_RC_LIB2}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/readiness-canary-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/readiness-canary/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/readiness-canary-rust/target/release/libreadiness_canary.a"
          "${MELON_RC_LIB2}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/readiness-canary/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/readiness-canary/Cargo.toml"
  VERBATIM)
add_custom_target(melon_readiness_canary_rust DEPENDS "${MELON_RC_LIB2}")
add_dependencies(melon_update melon_readiness_canary_rust)
target_link_libraries(melon_update PRIVATE "${MELON_RC_LIB2}")
set(MELON_AB_LIB
    "${CMAKE_BINARY_DIR}/apk-bundle-rust/libapk_bundle.a")
add_custom_command(
  OUTPUT "${MELON_AB_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/apk-bundle-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/apk-bundle/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/apk-bundle-rust/target/release/libapk_bundle.a"
          "${MELON_AB_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/apk-bundle/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/apk-bundle/Cargo.toml"
  VERBATIM)
add_custom_target(melon_apk_bundle_rust DEPENDS "${MELON_AB_LIB}")
add_dependencies(melon_update melon_apk_bundle_rust)
target_link_libraries(melon_update PRIVATE "${MELON_AB_LIB}")
set(MELON_HAD_LIB
    "${CMAKE_BINARY_DIR}/host-abi-deriver-rust/libhost_abi_deriver.a")
add_custom_command(
  OUTPUT "${MELON_HAD_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/host-abi-deriver-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/host-abi-deriver/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/host-abi-deriver-rust/target/release/libhost_abi_deriver.a"
          "${MELON_HAD_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/host-abi-deriver/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/host-abi-deriver/Cargo.toml"
  VERBATIM)
add_custom_target(melon_host_abi_deriver_rust DEPENDS "${MELON_HAD_LIB}")
add_dependencies(melon_update melon_host_abi_deriver_rust)
target_link_libraries(melon_update PRIVATE "${MELON_HAD_LIB}")
set(MELON_APS_LIB
    "${CMAKE_BINARY_DIR}/apk-signature-rust/libapk_signature.a")
add_custom_command(
  OUTPUT "${MELON_APS_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/apk-signature-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/apk-signature/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/apk-signature-rust/target/release/libapk_signature.a"
          "${MELON_APS_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/apk-signature/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/apk-signature/Cargo.toml"
  VERBATIM)
add_custom_target(melon_apk_signature_rust DEPENDS "${MELON_APS_LIB}")
add_dependencies(melon_update melon_apk_signature_rust)
target_link_libraries(melon_update PRIVATE "${MELON_APS_LIB}")
set(MELON_MSU_LIB
    "${CMAKE_BINARY_DIR}/melon-self-update-rust/libmelon_self_update.a")
add_custom_command(
  OUTPUT "${MELON_MSU_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/melon-self-update-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/melon-self-update/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/melon-self-update-rust/target/release/libmelon_self_update.a"
          "${MELON_MSU_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/melon-self-update/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/melon-self-update/Cargo.toml"
  VERBATIM)
add_custom_target(melon_self_update_rust DEPENDS "${MELON_MSU_LIB}")
add_dependencies(melon_update melon_self_update_rust)
target_link_libraries(melon_update PRIVATE "${MELON_MSU_LIB}")
# The Rust http_download archive uses libcurl. Link it after the Rust
# archives so linkers using --as-needed (the Flatpak SDK) keep it.
target_link_libraries(melon_update PRIVATE CURL::libcurl)
set(MELON_CLI_LIB
    "${CMAKE_BINARY_DIR}/updater-cli-rust/libupdater_cli.a")
add_custom_command(
  OUTPUT "${MELON_CLI_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/updater-cli-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/updater-cli/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/updater-cli-rust/target/release/libupdater_cli.a"
          "${MELON_CLI_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/updater-cli/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/updater-cli/Cargo.toml"
  VERBATIM)
add_custom_target(melon_updater_cli_rust DEPENDS "${MELON_CLI_LIB}")
add_dependencies(melon_updater melon_updater_cli_rust)
target_link_libraries(melon_updater PRIVATE "${MELON_CLI_LIB}")
set(MELON_GM_LIB
    "${CMAKE_BINARY_DIR}/game-mode-rust/libgame_mode.a")
add_custom_command(
  OUTPUT "${MELON_GM_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/game-mode-rust/target"
          "${MELON_CARGO}" build --release --offline
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/game-mode/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/game-mode-rust/target/release/libgame_mode.a"
          "${MELON_GM_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/game-mode/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/game-mode/Cargo.toml"
  VERBATIM)
add_custom_target(melon_game_mode_rust DEPENDS "${MELON_GM_LIB}")
add_dependencies(melon_runtime melon_game_mode_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_GM_LIB}")
set(MELON_RCF_LIB
    "${CMAKE_BINARY_DIR}/runtime-config-file-rust/libruntime_config_file.a")
add_custom_command(
  OUTPUT "${MELON_RCF_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/runtime-config-file-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/runtime-config-file/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/runtime-config-file-rust/target/release/libruntime_config_file.a"
          "${MELON_RCF_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/runtime-config-file/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/runtime-config-file/Cargo.toml"
  VERBATIM)
add_custom_target(melon_runtime_config_file_rust DEPENDS "${MELON_RCF_LIB}")
add_dependencies(melon_runtime melon_runtime_config_file_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_RCF_LIB}")
set(MELON_RC_LIB
    "${CMAKE_BINARY_DIR}/runtime-config-rust/libruntime_config.a")
add_custom_command(
  OUTPUT "${MELON_RC_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/runtime-config-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/runtime-config/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/runtime-config-rust/target/release/libruntime_config.a"
          "${MELON_RC_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/runtime-config/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/runtime-config/Cargo.toml"
          "${CMAKE_SOURCE_DIR}/crates/performance-policy/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/frame-rate-policy/src/lib.rs"
  VERBATIM)
add_custom_target(melon_runtime_config_rust DEPENDS "${MELON_RC_LIB}")
add_dependencies(melon_runtime melon_runtime_config_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_RC_LIB}")
set(MELON_DRPC_LIB
    "${CMAKE_BINARY_DIR}/discord-rpc-rust/libdiscord_rpc.a")
add_custom_command(
  OUTPUT "${MELON_DRPC_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/discord-rpc-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/discord-rpc/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/discord-rpc-rust/target/release/libdiscord_rpc.a"
          "${MELON_DRPC_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/discord-rpc/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/discord-rpc/Cargo.toml"
  VERBATIM)
add_custom_target(melon_discord_rpc_rust DEPENDS "${MELON_DRPC_LIB}")
add_dependencies(melon_runtime melon_discord_rpc_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_DRPC_LIB}")
set(MELON_SLOG_LIB
    "${CMAKE_BINARY_DIR}/session-log-rust/libsession_log.a")
add_custom_command(
  OUTPUT "${MELON_SLOG_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/session-log-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/session-log/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/session-log-rust/target/release/libsession_log.a"
          "${MELON_SLOG_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/session-log/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/session-log/Cargo.toml"
  VERBATIM)
add_custom_target(melon_session_log_rust DEPENDS "${MELON_SLOG_LIB}")
add_dependencies(melon_runtime melon_session_log_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_SLOG_LIB}")
set(MELON_GLP_LIB
    "${CMAKE_BINARY_DIR}/graphics-policy-rust/libgraphics_policy.a")
add_custom_command(
  OUTPUT "${MELON_GLP_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/graphics-policy-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/graphics-policy/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/graphics-policy-rust/target/release/libgraphics_policy.a"
          "${MELON_GLP_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/graphics-policy/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/graphics-policy/Cargo.toml"
  VERBATIM)
add_custom_target(melon_graphics_policy_rust DEPENDS "${MELON_GLP_LIB}")
add_dependencies(melon_runtime melon_graphics_policy_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_GLP_LIB}")
set(MELON_EXP_LIB
    "${CMAKE_BINARY_DIR}/experience-launch-rust/libexperience_launch.a")
add_custom_command(
  OUTPUT "${MELON_EXP_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/experience-launch-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/experience-launch/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/experience-launch-rust/target/release/libexperience_launch.a"
          "${MELON_EXP_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/experience-launch/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/experience-launch/Cargo.toml"
          "${CMAKE_SOURCE_DIR}/crates/experience-launch/build.rs"
  VERBATIM)
add_custom_target(melon_experience_launch_rust DEPENDS "${MELON_EXP_LIB}")
add_dependencies(melon_runtime melon_experience_launch_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_EXP_LIB}")
set(MELON_RCE_LIB
    "${CMAKE_BINARY_DIR}/runtime-config-editor-rust/libruntime_config_editor.a")
add_custom_command(
  OUTPUT "${MELON_RCE_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/runtime-config-editor-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/runtime-config-editor/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/runtime-config-editor-rust/target/release/libruntime_config_editor.a"
          "${MELON_RCE_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/runtime-config-editor/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/runtime-config-editor/Cargo.toml"
  VERBATIM)
add_custom_target(melon_runtime_config_editor_rust DEPENDS "${MELON_RCE_LIB}")
add_dependencies(melon_runtime melon_runtime_config_editor_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_RCE_LIB}")
set(MELON_IP_LIB
    "${CMAKE_BINARY_DIR}/instance-profiles-rust/libinstance_profiles.a")
add_custom_command(
  OUTPUT "${MELON_IP_LIB}"
  COMMAND "${CMAKE_COMMAND}" -E env
          "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/instance-profiles-rust/target"
          "${MELON_CARGO}" build --release
          --manifest-path "${CMAKE_SOURCE_DIR}/crates/instance-profiles/Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" -E copy
          "${CMAKE_BINARY_DIR}/instance-profiles-rust/target/release/libinstance_profiles.a"
          "${MELON_IP_LIB}"
  DEPENDS "${CMAKE_SOURCE_DIR}/crates/instance-profiles/src/lib.rs"
          "${CMAKE_SOURCE_DIR}/crates/instance-profiles/Cargo.toml"
  VERBATIM)
add_custom_target(melon_instance_profiles_rust DEPENDS "${MELON_IP_LIB}")
add_dependencies(melon_runtime melon_instance_profiles_rust)
target_link_libraries(melon_runtime PRIVATE "${MELON_IP_LIB}")
target_link_libraries(melon_runtime PUBLIC Threads::Threads)
target_link_libraries(melon_runtime PRIVATE
  Vulkan::Headers
  OpenSSL::Crypto
  CURL::libcurl
  nlohmann_json::nlohmann_json
  PkgConfig::GIO
  PkgConfig::LIBYAML
  PkgConfig::LIBPNG
  ${CMAKE_DL_LIBS}
)

# Keep GTK out of the process that loads Android libraries.
add_library(melon_failure_dialog_runtime STATIC
  src/runtime/failure_dialog.cc
  src/runtime/failure_reason.cc
  src/runtime/helper_program.cc
  src/runtime/settings_launcher.cc
)
add_library(Melon::FailureDialog ALIAS melon_failure_dialog_runtime)
target_include_directories(melon_failure_dialog_runtime PUBLIC include)
target_compile_definitions(melon_failure_dialog_runtime PRIVATE
  "MELON_INSTALL_LIBDIR=\"${CMAKE_INSTALL_LIBDIR}\""
)
melon_apply_compile_options(melon_failure_dialog_runtime)

add_executable(melon_failure_dialog
  src/runtime/software_rendering.cc
  src/ui/melon_failure_dialog.cc
)
target_include_directories(melon_failure_dialog PRIVATE
  include
  ${MELON_PLATFORM_GENERATED_INCLUDE_DIR}
)
target_link_libraries(melon_failure_dialog PRIVATE
  melon_failure_dialog_runtime
  PkgConfig::LIBADWAITA
)
melon_apply_compile_options(melon_failure_dialog)

enable_language(C)
find_package(Threads REQUIRED)





add_library(melon_settings_model STATIC
  src/ui/cursor_slots.cc
  src/ui/fflag_presets.cc
  src/ui/launcher_model.cc
  src/ui/link_handler.cc
  src/ui/settings_model.cc
  src/ui/slot_files.cc
  src/ui/sound_slots.cc
)
add_library(Melon::SettingsModel ALIAS melon_settings_model)
target_include_directories(melon_settings_model PUBLIC include)
target_link_libraries(melon_settings_model PUBLIC
  Melon::Runtime
  Melon::Update
  melon_services
  melon_vr_manifests
  PRIVATE PkgConfig::GIO
)
melon_apply_compile_options(melon_settings_model)

add_executable(melon_settings
  src/ui/fflag_editor.cc
  src/ui/launcher_pages.cc
  src/ui/melon_settings.cc
  src/ui/tray_icon.cc
)
include(${CMAKE_SOURCE_DIR}/cmake/MelonIcons.cmake)
add_dependencies(melon_settings melon_icon_resource)
target_include_directories(melon_settings PRIVATE
  ${MELON_PLATFORM_GENERATED_INCLUDE_DIR}
  ${CMAKE_CURRENT_BINARY_DIR}/generated
)
target_compile_definitions(melon_settings PRIVATE
  "MELON_DEFAULT_COMPATIBILITY_MANIFEST=\"${MELON_DEFAULT_COMPATIBILITY_MANIFEST}\""
)
target_link_libraries(melon_settings PRIVATE
  Melon::SettingsModel
  PkgConfig::LIBADWAITA
  PkgConfig::FONTCONFIG
  SDL3::SDL3
)
melon_apply_compile_options(melon_settings)

add_executable(melon_cookie_helper src/runtime/melon_cookie_helper.cc)
if(LIBSECRET_FOUND)
  target_link_libraries(melon_cookie_helper PRIVATE PkgConfig::LIBSECRET)
  target_compile_definitions(melon_cookie_helper PRIVATE MELON_HAVE_LIBSECRET=1)
else()
  message(WARNING "libsecret-1 headers missing: Roblox cookies will use private plaintext files")
endif()
melon_apply_compile_options(melon_cookie_helper)

add_library(melon_services STATIC
  src/services/http_client.cc
  src/services/auth_service.cc
  src/services/browser_tracker_service.cc
  src/services/client_settings_service.cc
  src/services/cursor_picture_source.cc
)
add_library(Melon::Services ALIAS melon_services)
target_include_directories(melon_services PUBLIC include)
target_link_libraries(melon_services PUBLIC
  melon_runtime
  CURL::libcurl
  nlohmann_json::nlohmann_json
)
melon_apply_compile_options(melon_services)

add_library(melon_webview_launcher STATIC
  src/runtime/webview_helper_launcher.cc
)
add_library(Melon::WebViewLauncher ALIAS melon_webview_launcher)
target_include_directories(melon_webview_launcher PUBLIC include)
target_link_libraries(melon_webview_launcher PUBLIC CURL::libcurl)
melon_apply_compile_options(melon_webview_launcher)

add_library(melon_webview_helper_policy STATIC
  src/webview/webview_helper_policy.cc
)
add_library(Melon::WebViewHelperPolicy ALIAS melon_webview_helper_policy)
target_include_directories(melon_webview_helper_policy PUBLIC src
  PRIVATE include)
target_link_libraries(melon_webview_helper_policy PUBLIC
  PkgConfig::WEBKITGTK6
  nlohmann_json::nlohmann_json
)
melon_apply_compile_options(melon_webview_helper_policy)

add_executable(melon_webview_helper
  src/webview/melon_webview_helper.cc
)
target_link_libraries(melon_webview_helper PRIVATE
  Melon::WebViewLauncher
  Melon::WebViewHelperPolicy
  Melon::Runtime
  PkgConfig::GTK4
  PkgConfig::WEBKITGTK6
)
melon_apply_compile_options(melon_webview_helper)

add_library(melon_auth_runtime_composition STATIC
  src/runtime/auth_runtime_composition.cc
  src/runtime/webview_roblox_cookie.cc
)
add_library(Melon::AuthRuntimeComposition ALIAS
  melon_auth_runtime_composition)
target_include_directories(melon_auth_runtime_composition PUBLIC include)
target_link_libraries(melon_auth_runtime_composition PUBLIC
  melon_legacy_jnivm
  melon_runtime
  melon_services
)
melon_apply_compile_options(melon_auth_runtime_composition)

add_library(melon_linker STATIC
  src/linker/linker.cc
)
target_include_directories(melon_linker PUBLIC include)
target_link_libraries(melon_linker PUBLIC
  dl
  linker
  melon_compat
  melon_bionic_stdio_runtime
  melon_bionic_abi_exports
)
melon_apply_compile_options(melon_linker)
# The Bionic linker expects IPLT boundaries that host executables do not have.
target_link_options(melon_linker INTERFACE
  -Wl,--defsym=__rela_iplt_start=0
  -Wl,--defsym=__rela_iplt_end=0
)

add_library(libc_shim STATIC
  src/libc_shim/libc_shim.cc
)
target_include_directories(libc_shim PUBLIC include)
melon_apply_compile_options(libc_shim)
target_link_libraries(melon_linker PUBLIC libc_shim)

add_subdirectory(stubs)
foreach(stub_target IN ITEMS
    stub_sys_m stub_sys_z stub_sys_dl stub_sys_c
    stub_android stub_log stub_mediandk stub_openmax
    stub_egl stub_glesv2 stub_vulkan)
  melon_apply_compile_options(${stub_target})
endforeach()

add_library(melon_window STATIC
  src/window/guest_lua_app_surface_recovery.cc
  src/window/roblox_fullscreen_menu_request_gate.cc
  src/window/video_driver_policy.cc
  src/window/window.cc
  src/window/window_creation_policy.cc
  src/window/window_fullscreen_request_gate.cc
  src/window/window_game_surface_bridge.cc
  src/window/wayland_commit_wait.cc
  src/window/window_pointer_capture_owner.cc
  src/window/window_resize_readiness_gate.cc
  src/window/right_drag_motion_trace.cc
  src/window/window_state_store.cc
  src/window/window_surface_lifecycle.cc
  src/window/window_text_input_owner.cc
)
target_include_directories(melon_window PUBLIC src)
melon_apply_compile_options(melon_window)
target_link_libraries(melon_window PUBLIC
  Melon::PlatformSdl
  Melon::SdlVulkanWsi
  SDL3::SDL3
  ${CMAKE_DL_LIBS}
  PRIVATE Melon::Runtime Melon::GlesTextOverlay Melon::GraphicsFoundation
)

add_library(melon_roblox_output_device_runtime STATIC
  src/audio/roblox_output_device_bridge.cc
)
target_include_directories(melon_roblox_output_device_runtime PUBLIC include)
target_include_directories(melon_roblox_output_device_runtime PRIVATE src)
target_link_libraries(melon_roblox_output_device_runtime PUBLIC
  melon_compat
  Melon::AudioSdl
  PRIVATE melon_linker
)
melon_apply_compile_options(melon_roblox_output_device_runtime)

add_library(melon_roblox_fullscreen_runtime STATIC
  src/runtime/roblox_fullscreen_runtime_bridge.cc
)
target_include_directories(melon_roblox_fullscreen_runtime PUBLIC include)
target_include_directories(melon_roblox_fullscreen_runtime PRIVATE src)
target_link_libraries(melon_roblox_fullscreen_runtime PUBLIC
  melon_compat
  PRIVATE
    melon_linker
    melon_window
    stub_log
)
melon_apply_compile_options(melon_roblox_fullscreen_runtime)

include(${CMAKE_SOURCE_DIR}/cmake/MelonInput.cmake)

add_library(melon_experience_runtime STATIC
  src/runtime/jnivm_platform_web_callbacks.cc
  src/runtime/roblox_experience_composition.cc
  src/runtime/roblox_fresh_game_launch_controller.cc
  src/runtime/roblox_lua_app_restart.cc
  src/runtime/roblox_platform_web_symbols.cc
)
add_library(Melon::ExperienceRuntime ALIAS melon_experience_runtime)
target_include_directories(melon_experience_runtime PUBLIC include)
target_include_directories(melon_experience_runtime PRIVATE src)
target_link_libraries(melon_experience_runtime PUBLIC
  Melon::Runtime
  Melon::WebViewLauncher
  PkgConfig::UTF8PROC
  PRIVATE
    Melon::AuthRuntimeComposition
    Melon::LegacyJni
    melon_linker
    melon_window
)
melon_apply_compile_options(melon_experience_runtime)

# Compatibility exports still used by the old startup path.
add_library(melon_bionic_abi_exports STATIC
  src/compat/bionic_abi_exports.cc
  src/compat/http_client_spin_guard.cc
)
target_include_directories(melon_bionic_abi_exports
  PUBLIC include
  PRIVATE src
)
melon_apply_compile_options(melon_bionic_abi_exports)
# These exported Bionic FORTIFY symbols intentionally overlap glibc's
# __*_chk entry points.  When the bridge is visible to whole-program LTO,
# GCC can fold a fortified host call back into its own compatibility wrapper
# and turn the resulting tail recursion into an infinite loop.  Keep this
# translation unit opaque to interprocedural optimization and make its calls
# to the host C library explicit external calls.
if(CMAKE_CXX_COMPILER_ID MATCHES "GNU|Clang")
  set_property(SOURCE src/compat/bionic_abi_exports.cc APPEND PROPERTY
    COMPILE_OPTIONS
      -fno-lto
      -fno-builtin
  )
endif()
target_link_libraries(melon_bionic_abi_exports PRIVATE
  melon_bionic_stdio_runtime
  melon_window
  Threads::Threads
)

add_library(melon_jni_onload_watchdog STATIC
  src/legacy/jni_onload_watchdog.cc
)
target_include_directories(melon_jni_onload_watchdog PUBLIC include)
target_link_libraries(melon_jni_onload_watchdog PUBLIC
  melon_failure_dialog_runtime
  Threads::Threads
)
melon_apply_compile_options(melon_jni_onload_watchdog)



add_library(melon_legacy_runtime STATIC
  src/legacy/legacy_runtime.cc
  src/runtime/roblox_text_input_jni_bridge.cc
)
target_include_directories(melon_legacy_runtime PRIVATE include src)
melon_apply_compile_options(melon_legacy_runtime)
if(CMAKE_CXX_COMPILER_ID STREQUAL "GNU")
  # Diagnostics from signal handlers cannot handle a failed write.
  set_property(SOURCE src/legacy/legacy_runtime.cc APPEND PROPERTY
    COMPILE_OPTIONS -Wno-unused-result
  )
endif()
target_link_libraries(melon_legacy_runtime PRIVATE
  melon_jni_onload_watchdog
  melon_legacy_jnivm
  melon_compat
  melon_runtime
  melon_input_runtime
  melon_experience_runtime
  melon_services
  melon_linker
  melon_bionic_abi_exports
  libc_shim
  melon_window
  melon_graphics_foundation
  melon_audio_sdl
)
target_compile_definitions(melon_legacy_runtime PRIVATE
  "MELON_DEFAULT_COMPATIBILITY_MANIFEST=\"${MELON_DEFAULT_COMPATIBILITY_MANIFEST}\""
)

add_executable(melon src/main.cc)
set_target_properties(melon PROPERTIES OUTPUT_NAME melon-core)
target_include_directories(melon PRIVATE include src)
melon_apply_compile_options(melon)
target_compile_definitions(melon PRIVATE
  "MELON_DEFAULT_COMPATIBILITY_MANIFEST=\"${MELON_DEFAULT_COMPATIBILITY_MANIFEST}\""
)
target_link_libraries(melon PRIVATE
  Melon::VR
  melon_legacy_runtime
  Melon::SettingsModel
  melon_auth_runtime_composition
  melon_failure_dialog_runtime
  melon_fmod_jni_audio_bridge
  melon_roblox_output_device_runtime
  melon_roblox_fullscreen_runtime
  melon_window
  libc_shim
)

# Libraries loaded with dlopen() need the stub symbols.
target_link_options(melon PRIVATE
  -Wl,--export-dynamic
)

# Native FreeBSD helper for Linuxulator's unsupported DF socket option.
# The helper is x86-64 assembly; other host architectures have nothing to
# assemble.
if(NOT CMAKE_SYSTEM_PROCESSOR MATCHES "^(x86_64|amd64|AMD64)$")
  set(MELON_BUILD_FREEBSD_SOCKET_HELPER OFF)
endif()
option(MELON_BUILD_FREEBSD_SOCKET_HELPER
  "Build the native FreeBSD Linuxulator socket helper" ON)
if(MELON_BUILD_FREEBSD_SOCKET_HELPER)
find_program(MELON_LLD_EXECUTABLE NAMES ld.lld REQUIRED)
find_program(MELON_ELFEDIT_EXECUTABLE NAMES elfedit REQUIRED)
get_filename_component(MELON_LLD_DIRECTORY
  "${MELON_LLD_EXECUTABLE}" DIRECTORY)
set(MELON_FREEBSD_SOCKET_HELPER
  "${CMAKE_BINARY_DIR}/melon_freebsd_socket_helper")
add_custom_command(
  OUTPUT "${MELON_FREEBSD_SOCKET_HELPER}"
  COMMAND "${CMAKE_CXX_COMPILER}"
    -x assembler-with-cpp
    -nostdlib
    -static
    -no-pie
    "-B${MELON_LLD_DIRECTORY}/"
    -fuse-ld=lld
    -Wl,-e,_start,--build-id=none,-z,noexecstack
    -o "${MELON_FREEBSD_SOCKET_HELPER}"
    "${CMAKE_SOURCE_DIR}/src/compat/freebsd_socket_helper.S"
  COMMAND "${MELON_ELFEDIT_EXECUTABLE}"
    --output-osabi FreeBSD "${MELON_FREEBSD_SOCKET_HELPER}"
  DEPENDS "${CMAKE_SOURCE_DIR}/src/compat/freebsd_socket_helper.S"
  COMMENT "Building native FreeBSD Linuxulator socket helper"
  VERBATIM
)
add_custom_target(melon_freebsd_socket_helper_build ALL
  DEPENDS "${MELON_FREEBSD_SOCKET_HELPER}"
)
add_dependencies(melon melon_freebsd_socket_helper_build)
endif()

# Update approvals are tied to the runtime's build ID. Some toolchains, such as
# nixpkgs', do not emit one by default.
target_link_options(melon PRIVATE "LINKER:--build-id=sha1")

set_target_properties(melon PROPERTIES
  BUILD_RPATH   "\$ORIGIN"
  INSTALL_RPATH "\$ORIGIN;\$ORIGIN/../${CMAKE_INSTALL_LIBDIR}/melon"
)

set(MELON_INSTALL_RUNTIME_DIR "${CMAKE_INSTALL_LIBDIR}/melon")
set(MELON_INSTALL_DATA_DIR "${CMAKE_INSTALL_DATADIR}/melon")

install(TARGETS melon
  RUNTIME DESTINATION "${CMAKE_INSTALL_BINDIR}"
)
install(TARGETS
    melon
    melon_updater
    melon_failure_dialog
    melon_settings
    melon_webview_helper
    melon_cookie_helper
   
    melon_audio_sdl
    melon_opensles
    stub_sys_m
    stub_sys_z
    stub_sys_dl
    stub_sys_c
    stub_android
    stub_log
    stub_mediandk
    stub_openmax
    stub_egl
    stub_glesv2
    stub_vulkan
  RUNTIME DESTINATION "${MELON_INSTALL_RUNTIME_DIR}"
  LIBRARY DESTINATION "${MELON_INSTALL_RUNTIME_DIR}"
)
if(MELON_BUILD_FREEBSD_SOCKET_HELPER)
install(PROGRAMS "${MELON_FREEBSD_SOCKET_HELPER}"
  DESTINATION "${MELON_INSTALL_RUNTIME_DIR}"
)
endif()
install(FILES
    config/roblox_compatibility.json
    config/roblox_signing_certificates.json
  DESTINATION "${MELON_INSTALL_DATA_DIR}/metadata"
)
# The installed desktop entry names the binary by its install path, so it
# launches from sessions whose PATH lacks the install prefix. Uses the prefix
# given at install time, not the configure-time one.
install(CODE "
  set(MELON_DESKTOP_BINDIR \"${CMAKE_INSTALL_BINDIR}\")
  if(NOT IS_ABSOLUTE \"\${MELON_DESKTOP_BINDIR}\")
    set(MELON_DESKTOP_BINDIR \"\${CMAKE_INSTALL_PREFIX}/\${MELON_DESKTOP_BINDIR}\")
  endif()
  file(READ \"${CMAKE_SOURCE_DIR}/packaging/io.github.dissering.Melon.desktop\"
       MELON_DESKTOP_ENTRY)
  string(REPLACE \"Exec=env SDL_VIDEODRIVER=wayland,x11 MELON_OPEN_GAME_DIRECTLY=0 melon-core %u\"
         \"Exec=env SDL_VIDEODRIVER=wayland,x11 MELON_OPEN_GAME_DIRECTLY=0 \${MELON_DESKTOP_BINDIR}/melon-core %u\"
         MELON_DESKTOP_ENTRY \"\${MELON_DESKTOP_ENTRY}\")
  string(REPLACE \"Exec=melon-core --\"
         \"Exec=\${MELON_DESKTOP_BINDIR}/melon-core --\"
         MELON_DESKTOP_ENTRY \"\${MELON_DESKTOP_ENTRY}\")
  file(WRITE \"${CMAKE_BINARY_DIR}/io.github.dissering.Melon.desktop\"
       \"\${MELON_DESKTOP_ENTRY}\")
  file(INSTALL \"${CMAKE_BINARY_DIR}/io.github.dissering.Melon.desktop\"
       DESTINATION \"\${CMAKE_INSTALL_PREFIX}/${CMAKE_INSTALL_DATADIR}/applications\")
")
install(CODE "
  set(MELON_DESKTOP_BINDIR \"${CMAKE_INSTALL_BINDIR}\")
  if(NOT IS_ABSOLUTE \"\${MELON_DESKTOP_BINDIR}\")
    set(MELON_DESKTOP_BINDIR \"\${CMAKE_INSTALL_PREFIX}/\${MELON_DESKTOP_BINDIR}\")
  endif()
  file(READ \"${CMAKE_SOURCE_DIR}/packaging/io.github.dissering.Melon-game.desktop\"
       MELON_GAME_DESKTOP_ENTRY)
  string(REPLACE \"Exec=env SDL_VIDEODRIVER=wayland,x11 melon-core --play %u\"
         \"Exec=env SDL_VIDEODRIVER=wayland,x11 \${MELON_DESKTOP_BINDIR}/melon-core --play %u\"
         MELON_GAME_DESKTOP_ENTRY \"\${MELON_GAME_DESKTOP_ENTRY}\")
  file(WRITE \"${CMAKE_BINARY_DIR}/io.github.dissering.Melon-game.desktop\"
       \"\${MELON_GAME_DESKTOP_ENTRY}\")
  file(INSTALL \"${CMAKE_BINARY_DIR}/io.github.dissering.Melon-game.desktop\"
       DESTINATION \"\${CMAKE_INSTALL_PREFIX}/${CMAKE_INSTALL_DATADIR}/applications\")
")
# The AppStream metadata carries the unique build version (MELON_VERSION).
configure_file(
  "${CMAKE_SOURCE_DIR}/packaging/io.github.dissering.Melon.metainfo.xml"
  "${CMAKE_BINARY_DIR}/io.github.dissering.Melon.metainfo.xml"
  @ONLY
)
install(FILES "${CMAKE_BINARY_DIR}/io.github.dissering.Melon.metainfo.xml"
  DESTINATION "${CMAKE_INSTALL_DATADIR}/metainfo"
)
install(FILES packaging/io.github.dissering.Melon.svg
  DESTINATION "${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps"
)
set(MELON_HICOLOR_ICON_SIZES
  16 22 24 32 36 48 64 72 96 128 192 256 512
)
# Generated icons are committed, so ImageMagick is not a build dependency.
foreach(icon_size IN LISTS MELON_HICOLOR_ICON_SIZES)
  install(FILES
      "packaging/icons/hicolor/${icon_size}x${icon_size}/apps/io.github.dissering.Melon.png"
    DESTINATION
      "${CMAKE_INSTALL_DATADIR}/icons/hicolor/${icon_size}x${icon_size}/apps"
  )
endforeach()
install(CODE "
  if(NOT DEFINED ENV{DESTDIR} OR \"\$ENV{DESTDIR}\" STREQUAL \"\")
    find_program(MELON_GTK_UPDATE_ICON_CACHE gtk-update-icon-cache)
    if(MELON_GTK_UPDATE_ICON_CACHE)
      execute_process(
        COMMAND \"\${MELON_GTK_UPDATE_ICON_CACHE}\" --force
                --ignore-theme-index
                \"\${CMAKE_INSTALL_PREFIX}/${CMAKE_INSTALL_DATADIR}/icons/hicolor\"
        RESULT_VARIABLE MELON_ICON_CACHE_RESULT
      )
      if(NOT MELON_ICON_CACHE_RESULT EQUAL 0)
        message(WARNING \"Failed to refresh the hicolor icon cache\")
      endif()
    endif()
    find_program(MELON_UPDATE_DESKTOP_DATABASE update-desktop-database)
    if(MELON_UPDATE_DESKTOP_DATABASE)
      execute_process(
        COMMAND \"\${MELON_UPDATE_DESKTOP_DATABASE}\" -q
                \"\${CMAKE_INSTALL_PREFIX}/${CMAKE_INSTALL_DATADIR}/applications\"
        RESULT_VARIABLE MELON_DESKTOP_DATABASE_RESULT
      )
      if(NOT MELON_DESKTOP_DATABASE_RESULT EQUAL 0)
        message(WARNING \"Failed to refresh the desktop MIME cache\")
      endif()
    endif()
  endif()
")

set(MELON_PACKAGE_NAMES melon melon-nightly melon melon-nightly)
set(MELON_PACKAGE_NAME "melon" CACHE STRING
  "Native package name"
)
set(MELON_PACKAGE_VERSION "${MELON_VERSION}" CACHE STRING
  "Native package version"
)
set(MELON_PACKAGE_VERSION_SUFFIX "" CACHE STRING
  "Native package version suffix"
)
if(NOT MELON_PACKAGE_NAME IN_LIST MELON_PACKAGE_NAMES)
  string(JOIN ", " MELON_PACKAGE_NAMES_TEXT ${MELON_PACKAGE_NAMES})
  message(FATAL_ERROR
    "MELON_PACKAGE_NAME must be one of ${MELON_PACKAGE_NAMES_TEXT}")
endif()

set(CPACK_PACKAGE_NAME "${MELON_PACKAGE_NAME}")
set(CPACK_PACKAGE_VERSION
  "${MELON_PACKAGE_VERSION}${MELON_PACKAGE_VERSION_SUFFIX}"
)
set(CPACK_PACKAGE_VENDOR "Melon")
set(CPACK_PACKAGE_CONTACT "vii <dissering14@gmail.com>")
set(CPACK_PACKAGE_HOMEPAGE_URL "https://github.com/dissering/Melon")
set(CPACK_PACKAGE_DESCRIPTION_SUMMARY "${PROJECT_DESCRIPTION}")
set(CPACK_PACKAGE_DESCRIPTION
  "Runs the Android Roblox client on Linux."
)
set(CPACK_RESOURCE_FILE_LICENSE "${CMAKE_SOURCE_DIR}/LICENSE")
set(CPACK_PACKAGING_INSTALL_PREFIX "/usr")
set(CPACK_STRIP_FILES TRUE)

set(CPACK_DEBIAN_FILE_NAME DEB-DEFAULT)
set(CPACK_DEBIAN_PACKAGE_MAINTAINER "vii <dissering14@gmail.com>")
set(CPACK_DEBIAN_PACKAGE_SECTION "games")
set(CPACK_DEBIAN_PACKAGE_PRIORITY "optional")
set(CPACK_DEBIAN_PACKAGE_SHLIBDEPS ON)

set(CPACK_RPM_FILE_NAME RPM-DEFAULT)
set(CPACK_RPM_PACKAGE_RELEASE_DIST ON)
set(CPACK_RPM_PACKAGE_LICENSE "Apache-2.0")
set(CPACK_RPM_PACKAGE_GROUP "Amusements/Games")
set(CPACK_RPM_PACKAGE_AUTOREQPROV ON)

# libmediandk opens libavcodec at runtime, which the automatic dependency
# scans cannot see. The major must match the headers it was built with.
if(MELON_LIBAVCODEC_MAJOR)
  set(CPACK_DEBIAN_PACKAGE_DEPENDS "libavcodec${MELON_LIBAVCODEC_MAJOR} | libavcodec-extra${MELON_LIBAVCODEC_MAJOR}")
  set(CPACK_RPM_PACKAGE_REQUIRES "libavcodec.so.${MELON_LIBAVCODEC_MAJOR}()(64bit)")
endif()

# Every variant installs the same /usr/bin/melon-core and /usr/share/melon,
# so only one of them can be present at a time.
set(MELON_PACKAGE_SIBLINGS ${MELON_PACKAGE_NAMES})
list(REMOVE_ITEM MELON_PACKAGE_SIBLINGS "${MELON_PACKAGE_NAME}")
string(JOIN ", " MELON_PACKAGE_CONFLICTS ${MELON_PACKAGE_SIBLINGS})
set(CPACK_DEBIAN_PACKAGE_CONFLICTS "${MELON_PACKAGE_CONFLICTS}")
set(CPACK_DEBIAN_PACKAGE_REPLACES "${MELON_PACKAGE_CONFLICTS}")
set(CPACK_RPM_PACKAGE_CONFLICTS "${MELON_PACKAGE_CONFLICTS}")
include(CPack)

add_dependencies(melon all_stubs)
add_dependencies(melon melon_failure_dialog melon_settings)
add_dependencies(melon melon_webview_helper melon_cookie_helper
 )


