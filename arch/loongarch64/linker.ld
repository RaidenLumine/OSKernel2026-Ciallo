/* File: arch/loongarch64/linker.ld
 * Purpose: Place the shared LoongArch kernel where QEMU loads `-kernel`.
 *
 * QEMU's `hw/loongarch/boot.c` loads the ELF's segments at their link
 * addresses and sets PC to the ELF entry.  0x9000_0000_0020_0000 is the
 * cached direct window (DMW1) plus two megabytes of physical RAM, the same
 * convention Linux uses for this machine.  The entry configures DMW1 before
 * any code at this address runs.
 *
 * The symbols between `__text_start` and `__pool_end` are the names the
 * machine-neutral kernel and frame allocator ask for on every bare-metal
 * build.  The page tables live in `.bss`, so that section is NOLOAD; the
 * entry clears it before Rust starts. */

OUTPUT_ARCH(loongarch)
ENTRY(_start)

POOL_SIZE = 64M;

SECTIONS
{
    . = 0x9000000000200000;
    __kernel_start = .;

    __text_start = .;
    .text : {
        KEEP(*(.text.boot))
        *(.text .text.*)
    }
    __text_end = .;

    . = ALIGN(4096);
    __rodata_start = .;
    .rodata : {
        *(.srodata .srodata.*)
        *(.rodata .rodata.*)
    }
    __rodata_end = .;

    . = ALIGN(4096);
    __data_start = .;
    .data : {
        *(.sdata .sdata.*)
        *(.data .data.*)
    }
    __data_end = .;

    . = ALIGN(4096);
    __bss_start = .;
    .bss (NOLOAD) : {
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(.bss.stack)
        *(COMMON)
    }
    __bss_end = .;

    . = ALIGN(4096);
    __pool_start = .;
    .pool (NOLOAD) : {
        . += POOL_SIZE;
    }
    __pool_end = .;

    __kernel_end = .;

    /* The low bank of RAM ends at 256 MiB whatever `-m` says, and devices
     * start there.  A heap or pool grown past it would hand out registers. */
    ASSERT(__kernel_end <= 0x9000000010000000, "the kernel outgrew low RAM")

    /DISCARD/ : {
        *(.comment)
        *(.eh_frame*)
        *(.note .note.*)
    }
}
