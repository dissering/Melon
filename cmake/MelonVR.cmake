# Copyright 2026 Melon Project Authors
# Licensed under the Apache License, Version 2.0.

include_guard(GLOBAL)

# VR support has been removed from Melon: no OpenXR/headset code is
# built. MELON_ENABLE_VR is always OFF; the melon_vr library below is
# the upstream "VR disabled" stub surface only, so existing call sites
# (command line, settings model, input) keep linking unchanged and
# `--vr` reports that VR is not supported in this build.
set(MELON_ENABLE_VR OFF)

# Runtime manifest lookup, shared with the settings window.
add_library(melon_vr_manifests STATIC src/vr/runtime_manifests.cc)
target_include_directories(melon_vr_manifests PUBLIC "${CMAKE_SOURCE_DIR}/include")
target_link_libraries(melon_vr_manifests PRIVATE nlohmann_json::nlohmann_json)
melon_apply_compile_options(melon_vr_manifests)

add_library(melon_vr STATIC
  src/vr/diagnostics.cc
  src/vr/headset_detection.cc
  src/vr/openxr_disabled.cc
  src/vr/openxr_backend_mode.cc
  src/vr/vr_perf.cc
  src/vr/vr_mirror.cc
  src/vr/xr_controller.cc
  src/vr/xr_actions_disabled.cc
  src/vr/roblox_vr_address_resolver.cc
  src/vr/roblox_vr_device_bridge.cc
  src/vr/emoji_catalog.cc
  src/vr/virtual_keyboard.cc)
add_library(Melon::VR ALIAS melon_vr)
target_include_directories(melon_vr PUBLIC "${CMAKE_SOURCE_DIR}/include")
target_include_directories(melon_vr PRIVATE "${CMAKE_SOURCE_DIR}/src")
target_link_libraries(melon_vr PUBLIC Vulkan::Headers melon_vr_manifests
  PRIVATE nlohmann_json::nlohmann_json)
# shm_open for the desktop eye mirror lives in librt on glibc.
find_library(MELON_RT_LIBRARY rt)
if(MELON_RT_LIBRARY)
  target_link_libraries(melon_vr PUBLIC ${MELON_RT_LIBRARY})
endif()
melon_apply_compile_options(melon_vr)
