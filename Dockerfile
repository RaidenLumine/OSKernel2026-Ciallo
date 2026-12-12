# File: Dockerfile
# Purpose: The build environment for the OS-kernel contest submission.
#
# The runner builds this file in a clone of the repository, then runs `make
# all` in the container.  The base image is the contest's own image so the
# QEMU version matches the runner.  The pinned toolchain is installed here
# rather than fetched by rustup during the build, so the Rust part of the
# build is reproducible from the image alone.
#
# The clone the runner makes contains no hidden files, so the Makefile
# restores the cargo configuration and the vendor checksums from their
# non-hidden copies before it compiles anything.

FROM zhouzhouyi/os-contest:20260510

RUN rustup toolchain install nightly-2026-11-02 \
        --profile minimal \
        --component clippy rustfmt llvm-tools-preview \
        --target x86_64-unknown-none \
        --target aarch64-unknown-none \
        --target riscv64gc-unknown-none-elf \
        --target loongarch64-unknown-none \
    && rustup default nightly-2026-11-02

WORKDIR /kernel
COPY . /kernel

RUN make all

CMD ["/bin/bash"]
