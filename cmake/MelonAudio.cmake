# Copyright 2026 Melon Project Authors
# Licensed under the Apache License, Version 2.0.

include_guard(GLOBAL)

get_filename_component(MELON_AUDIO_ROOT
  "${CMAKE_CURRENT_LIST_DIR}/.." ABSOLUTE
)

# SDL 3.4 provides the callback needed for OpenSL buffer completion.
find_package(SDL3 3.4 REQUIRED CONFIG)
find_package(Threads REQUIRED)

add_library(melon_audio_core STATIC
  ${MELON_AUDIO_ROOT}/src/audio/audio_sink.cc
)
target_include_directories(melon_audio_core PUBLIC
  ${MELON_AUDIO_ROOT}/include
)
target_compile_features(melon_audio_core PUBLIC cxx_std_17)
set_target_properties(melon_audio_core PROPERTIES
  POSITION_INDEPENDENT_CODE ON
)
add_library(Melon::AudioCore ALIAS melon_audio_core)

add_library(melon_audio_sdl SHARED
  ${MELON_AUDIO_ROOT}/src/audio/sdl_audio_capture.cc
  ${MELON_AUDIO_ROOT}/src/audio/sdl_audio_sink.cc
)
target_include_directories(melon_audio_sdl PUBLIC
  ${MELON_AUDIO_ROOT}/include
)
target_link_libraries(melon_audio_sdl PUBLIC
  Melon::AudioCore
  SDL3::SDL3
)
target_compile_features(melon_audio_sdl PUBLIC cxx_std_17)
set_target_properties(melon_audio_sdl PROPERTIES
  POSITION_INDEPENDENT_CODE ON
  BUILD_RPATH_USE_ORIGIN TRUE
  BUILD_RPATH "\$ORIGIN"
  INSTALL_RPATH "\$ORIGIN"
)
add_library(Melon::AudioSdl ALIAS melon_audio_sdl)

add_library(melon_audio_fmod_java_runtime STATIC
  ${MELON_AUDIO_ROOT}/src/audio/fmod_java_audio_runtime.cc
)
target_include_directories(melon_audio_fmod_java_runtime PUBLIC
  ${MELON_AUDIO_ROOT}/include
)
target_link_libraries(melon_audio_fmod_java_runtime PUBLIC
  Melon::AudioSdl
  Threads::Threads
)
target_compile_features(melon_audio_fmod_java_runtime PUBLIC cxx_std_17)
set_target_properties(melon_audio_fmod_java_runtime PROPERTIES
  POSITION_INDEPENDENT_CODE ON
)
add_library(Melon::FmodJavaAudioRuntime ALIAS
  melon_audio_fmod_java_runtime
)

add_library(melon_fmod_jni_audio_bridge STATIC
  ${MELON_AUDIO_ROOT}/src/audio/fmod_jni_audio_bridge.cc
  ${MELON_AUDIO_ROOT}/src/audio/webrtc_jni_audio_bridge.cc
)
target_include_directories(melon_fmod_jni_audio_bridge PUBLIC
  ${MELON_AUDIO_ROOT}/include
)
target_link_libraries(melon_fmod_jni_audio_bridge PUBLIC
  Melon::FmodJavaAudioRuntime
  Melon::LegacyJni
)
target_compile_features(melon_fmod_jni_audio_bridge PUBLIC cxx_std_17)
set_target_properties(melon_fmod_jni_audio_bridge PROPERTIES
  POSITION_INDEPENDENT_CODE ON
)
add_library(Melon::FmodJniAudioBridge ALIAS
  melon_fmod_jni_audio_bridge
)

add_library(melon_audio_opensl_adapter STATIC
  ${MELON_AUDIO_ROOT}/src/audio/opensl_simple_buffer_queue.cc
)
target_include_directories(melon_audio_opensl_adapter PUBLIC
  ${MELON_AUDIO_ROOT}/include
)
target_link_libraries(melon_audio_opensl_adapter PUBLIC
  Melon::AudioCore
  Threads::Threads
)
target_compile_features(melon_audio_opensl_adapter PUBLIC cxx_std_17)
set_target_properties(melon_audio_opensl_adapter PROPERTIES
  POSITION_INDEPENDENT_CODE ON
)
add_library(Melon::AudioOpenSlAdapter ALIAS
  melon_audio_opensl_adapter
)

add_library(melon_audio INTERFACE)
target_link_libraries(melon_audio INTERFACE
  Melon::AudioSdl
  Melon::AudioOpenSlAdapter
)
add_library(Melon::Audio ALIAS melon_audio)

# Desktop builds use opensl_abi.h when NDK headers are unavailable.
find_path(MELON_OPENSL_CORE_INCLUDE_DIR SLES/OpenSLES.h)
find_path(MELON_OPENSL_ANDROID_INCLUDE_DIR SLES/OpenSLES_Android.h)
if(MELON_OPENSL_CORE_INCLUDE_DIR AND MELON_OPENSL_ANDROID_INCLUDE_DIR)
  target_include_directories(melon_audio_opensl_adapter PUBLIC
    ${MELON_OPENSL_CORE_INCLUDE_DIR}
    ${MELON_OPENSL_ANDROID_INCLUDE_DIR}
  )
  target_compile_definitions(melon_audio_opensl_adapter PUBLIC
    MELON_USE_SYSTEM_OPENSL_HEADERS=1
  )
  message(STATUS "Melon audio: using system Android OpenSL headers")
else()
  message(STATUS
    "Melon audio: Android OpenSL headers unavailable; using minimal queue ABI boundary"
  )
endif()

add_library(melon_opensles SHARED
  ${MELON_AUDIO_ROOT}/src/audio/opensl_playback_runtime.cc
)
target_include_directories(melon_opensles PUBLIC
  ${MELON_AUDIO_ROOT}/include
)
target_link_libraries(melon_opensles PRIVATE
  Melon::Audio
)
target_compile_features(melon_opensles PRIVATE cxx_std_17)
set_target_properties(melon_opensles PROPERTIES
  OUTPUT_NAME OpenSLES
  PREFIX "lib"
  SUFFIX ".so"
  LIBRARY_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}"
  CXX_VISIBILITY_PRESET hidden
  VISIBILITY_INLINES_HIDDEN YES
  BUILD_RPATH_USE_ORIGIN TRUE
  BUILD_RPATH "\$ORIGIN"
  INSTALL_RPATH "\$ORIGIN"
)
target_link_options(melon_opensles PRIVATE
  "-Wl,-soname,libOpenSLES.so"
  "-Wl,--exclude-libs,ALL"
)

if(BUILD_TESTING AND TARGET GTest::gtest_main)
  add_executable(audio_foundation_test
    ${MELON_AUDIO_ROOT}/tests/audio_foundation_test.cc
    ${MELON_AUDIO_ROOT}/stubs/libopensl_stub.cc
  )
  target_link_libraries(audio_foundation_test PRIVATE
    Melon::Audio
    GTest::gtest_main
  )
  target_compile_features(audio_foundation_test PRIVATE cxx_std_17)
  include(GoogleTest)
  gtest_discover_tests(audio_foundation_test
    PROPERTIES ENVIRONMENT "SDL_AUDIODRIVER=dummy"
  )

  add_executable(opensl_playback_runtime_test
    ${MELON_AUDIO_ROOT}/tests/opensl_playback_runtime_test.cc
  )
  target_link_libraries(opensl_playback_runtime_test PRIVATE
    melon_opensles
    Melon::AudioSdl
    GTest::gtest_main
  )
  target_compile_features(opensl_playback_runtime_test PRIVATE cxx_std_17)
  gtest_discover_tests(opensl_playback_runtime_test
    PROPERTIES ENVIRONMENT "SDL_AUDIODRIVER=dummy"
  )

  add_executable(fmod_java_audio_runtime_test
    ${MELON_AUDIO_ROOT}/tests/fmod_java_audio_runtime_test.cc
  )
  target_link_libraries(fmod_java_audio_runtime_test PRIVATE
    Melon::FmodJavaAudioRuntime
    GTest::gtest_main
    Threads::Threads
  )
  target_compile_features(fmod_java_audio_runtime_test PRIVATE cxx_std_17)
  gtest_discover_tests(fmod_java_audio_runtime_test
    PROPERTIES ENVIRONMENT "SDL_AUDIODRIVER=dummy"
  )

  add_executable(fmod_jni_audio_bridge_test
    ${MELON_AUDIO_ROOT}/tests/fmod_jni_audio_bridge_test.cc
  )
  target_link_libraries(fmod_jni_audio_bridge_test PRIVATE
    Melon::FmodJniAudioBridge
    GTest::gtest_main
  )
  target_compile_features(fmod_jni_audio_bridge_test PRIVATE cxx_std_17)
  gtest_discover_tests(fmod_jni_audio_bridge_test
    PROPERTIES ENVIRONMENT "SDL_AUDIODRIVER=dummy"
  )
endif()
