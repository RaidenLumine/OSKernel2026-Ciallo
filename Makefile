# File: Makefile
# Purpose: The build entry point used by the OS-kernel contest runner.
#
# The runner clones the repository, drops every hidden file and directory, and
# runs `make all` in the root.  This tree keeps two things in hidden paths that
# a build needs: the cargo target configuration and the checksum files cargo
# uses to trust `vendor/`.  `prepare` restores both from non-hidden copies.
# Crates are vendored, so cargo itself never needs a registry or a cache.  The
# one download that can happen on a fresh runner is rustup installing the
# pinned toolchain; the mirror variables below make that reachable.
#
# `kernel-rv` and `kernel-la` are the same shared kernel built for two
# targets.  The LoongArch image boots the virt machine, finds the virtio
# block device on PCI, mounts the runner's EXT4 volume and enters native
# test ELFs through a syscall trap.  What each image has been measured to run
# is in docs/status.md.
#
# Usage:
#   make all             build both kernels
#   make PROFILE=release all   build with the release profile
#   make sync-config     refresh cargo-config.toml from the working tree
#   make clean           remove the two delivered kernels

SHELL := /bin/sh

CARGO ?= cargo
RUSTC ?= rustc
RUSTUP_TOOLCHAIN ?= nightly-2026-11-02

# The runner reaches neither static.rust-lang.org nor the USTC mirror for the
# large component downloads, so rustup cannot install the pinned nightly on
# its own.  rsproxy.cn carries the same dated nightly and served every
# component in an end-to-end fresh-toolchain build of both kernels.  These are
# exports so the rustup that cargo starts inherits them; a runner that already
# has the toolchain installed is unaffected, since rustup then downloads
# nothing.  Override either variable from the environment to use another
# mirror.
export RUSTUP_DIST_SERVER ?= https://rsproxy.cn
export RUSTUP_UPDATE_ROOT ?= https://rsproxy.cn/rustup

RV_TARGET := riscv64gc-unknown-none-elf
LA_TARGET := loongarch64-unknown-none
PROFILE ?= debug
RV_PROFILE_DIR := $(if $(filter release,$(PROFILE)),release,debug)
RV_PROFILE_FLAG := $(if $(filter release,$(PROFILE)),--release,)
LA_PROFILE_DIR := $(RV_PROFILE_DIR)
LA_PROFILE_FLAG := $(RV_PROFILE_FLAG)

.PHONY: all prepare sync-config clean

all: kernel-rv kernel-la

prepare:
	mkdir -p .cargo
	cp cargo-config.toml .cargo/config.toml
	@set -e; for checksum in vendor-checksums/*.json; do \
		crate=$$(basename "$$checksum" .json); \
		cp "$$checksum" "vendor/$$crate/.cargo-checksum.json"; \
	done

kernel-rv: prepare
	$(CARGO) build --offline -p bootloader --target $(RV_TARGET) $(RV_PROFILE_FLAG)
	cp target/$(RV_TARGET)/$(RV_PROFILE_DIR)/bootloader $@

kernel-la: prepare
	RUSTUP_TOOLCHAIN=$(RUSTUP_TOOLCHAIN) $(CARGO) build --offline \
		-p bootloader --target $(LA_TARGET) $(LA_PROFILE_FLAG)
	cp target/$(LA_TARGET)/$(LA_PROFILE_DIR)/bootloader $@

sync-config:
	cp .cargo/config.toml cargo-config.toml

clean:
	rm -f kernel-rv kernel-la
