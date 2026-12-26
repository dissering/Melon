# Modified by vii. See README credits.
.DEFAULT_GOAL := all
.PHONY: all build release debug apk install register-url-handler release-runtime portable standalone appimage flatpak flatpak-build run-flatpak run run-smoke run-unlimited run-game run-input run-resize run-network auto-run run-gles run-angle update-roblox update-auto update-auto-launch payload-status payload-rollback clean submodules help

BUILD_DIR  := build
TEST_BUILD_DIR ?= build-test
BINARY     := $(BUILD_DIR)/melon-core
JOBS       := $(shell nproc)
BUILD_TYPE ?= Release
LIBC ?= auto
MODE ?= standalone
CMAKE_TOOLCHAIN_FILE ?=
CMAKE_SYSROOT ?=
RELEASE_BUILD_DIR ?=
PORTABLE_MODE ?= standalone
PORTABLE_CANONICAL_MODE := $(if $(filter dynamic minimal,$(PORTABLE_MODE)),thin,$(if $(filter full static,$(PORTABLE_MODE)),standalone,$(PORTABLE_MODE)))
PORTABLE_DIR ?= dist/melon-linux-x86_64-glibc-$(PORTABLE_CANONICAL_MODE)
APPIMAGE ?= dist/Melon-x86_64.AppImage
APPIMAGE_FORMAT ?= classic
ANYLINUX_PACKAGER ?= quick-sharun
ANYLINUX_APPIMAGETOOL ?= appimagetool
PREFIX ?= /usr
FLATPAK_BUILD_DIR ?= build-flatpak
FLATPAK_MANIFEST ?= packaging/flatpak/io.github.dissering.Melon.json
FLATPAK_JOBS ?= 2

define build_native_runtime
	@git submodule update --init --recursive
	@cmake -S . -B "$(3)" \
		-DCMAKE_BUILD_TYPE="$(1)" \
		-DBUILD_TESTING="$(2)" \
		-DCMAKE_EXPORT_COMPILE_COMMANDS=ON \
		$(if $(strip $(CMAKE_TOOLCHAIN_FILE)),-DCMAKE_TOOLCHAIN_FILE="$(CMAKE_TOOLCHAIN_FILE)") \
		$(if $(strip $(CMAKE_SYSROOT)),-DCMAKE_SYSROOT="$(CMAKE_SYSROOT)")
	@cmake --build "$(3)" -j"$(JOBS)"
endef

all: build

build:
	$(call build_native_runtime,$(BUILD_TYPE),OFF,$(BUILD_DIR))

release:
	@MELON_BUILD_JOBS="$(JOBS)" \
		MELON_BUILD_TYPE="$(BUILD_TYPE)" \
		MELON_RELEASE_BUILD_DIR="$(RELEASE_BUILD_DIR)" \
		CMAKE_TOOLCHAIN_FILE="$(CMAKE_TOOLCHAIN_FILE)" \
		CMAKE_SYSROOT="$(CMAKE_SYSROOT)" \
		./scripts/build_release.sh --libc "$(LIBC)" --mode "$(MODE)"

debug:
	$(call build_native_runtime,Debug,OFF,$(BUILD_DIR))

install:
	@cmake --install "$(BUILD_DIR)" --prefix "$(PREFIX)"

register-url-handler: build
	@./scripts/register_url_handler.sh --set-default \
		--executable "$(abspath $(BINARY))" \
		--desktop-file "$(abspath packaging/io.github.dissering.Melon.desktop)"

apk:
ifndef APK
	$(error APK variable not set. Usage: make apk APK=/path/to/roblox-x86_64.apk)
endif
	@./scripts/build.sh --apk "$(APK)" --build-type $(BUILD_TYPE) --jobs $(JOBS)

release-runtime: build

portable: appimage

standalone: appimage

appimage: release-runtime
	@MELON_APPIMAGE_FORMAT="$(APPIMAGE_FORMAT)" \
		MELON_ANYLINUX_PACKAGER="$(ANYLINUX_PACKAGER)" \
		MELON_ANYLINUX_APPIMAGETOOL="$(ANYLINUX_APPIMAGETOOL)" \
		./scripts/package_portable.sh --build-dir "$(BUILD_DIR)" \
		--libc glibc --output "$(PORTABLE_DIR)" --mode "$(PORTABLE_MODE)" \
		--appimage "$(APPIMAGE)"

flatpak:
	@./scripts/build_flatpak.sh \
		--build-dir "$(FLATPAK_BUILD_DIR)" \
		--manifest "$(FLATPAK_MANIFEST)" \
		--jobs "$(FLATPAK_JOBS)"

flatpak-build:
	@./scripts/build_flatpak.sh \
		--no-install \
		--build-dir "$(FLATPAK_BUILD_DIR)" \
		--manifest "$(FLATPAK_MANIFEST)" \
		--jobs "$(FLATPAK_JOBS)"

run-flatpak:
	@flatpak run io.github.dissering.Melon

run: export MELON_AUTO_EXIT_AFTER_PRESENT_MS = 0
run: build
	@$(BINARY)

run-smoke: export MELON_AUTO_EXIT_AFTER_PRESENT_MS = 3000
run-smoke: release-runtime
	@./scripts/real_bringup_smoke.sh C

run-unlimited: export MELON_FRAME_RATE_LIMIT = unlimited
run-unlimited: export MELON_VSYNC = off
run-unlimited: export MELON_AUTO_EXIT_AFTER_PRESENT_MS = 5000
run-unlimited: release-runtime
	@./scripts/real_bringup_smoke.sh C

run-game: release-runtime
	@./scripts/real_bringup_smoke.sh GAME

run-input: release-runtime
	@./scripts/real_bringup_smoke.sh INPUT

run-resize: release-runtime
	@./scripts/real_bringup_smoke.sh RESIZE

run-network: export MELON_PLACE_ID = $(PLACE_ID)
run-network: release-runtime
ifndef PLACE_ID
	$(error PLACE_ID variable not set. Usage: make run-network PLACE_ID=positive-place-id)
endif
	@./scripts/real_bringup_smoke.sh NETWORK

auto-run:
	@./scripts/auto_runtime_loop.sh

run-gles: build
	@$(BINARY) --graphics opengl

run-angle: build
	@$(BINARY) --graphics angle-vulkan

update-roblox:
	@./scripts/update_roblox_payload.sh

update-auto: build
	@./$(BUILD_DIR)/melon_updater update

update-auto-launch: build
	@./$(BUILD_DIR)/melon_updater update
	@./$(BINARY)

payload-status: build
	@./$(BUILD_DIR)/melon_updater status

payload-rollback: build
	@./$(BUILD_DIR)/melon_updater rollback

submodules:
	@./scripts/add_submodules.sh

clean:
	rm -rf $(BUILD_DIR) $(TEST_BUILD_DIR)
	@echo "Build directories removed."

help:
	@grep -E '^[a-zA-Z_-]+:.*##' $(MAKEFILE_LIST) \
		| awk 'BEGIN {FS = ":.*## "}; {printf "  \033[36m%-22s\033[0m %s\n", $$1, $$2}'
