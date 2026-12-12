OUTPUT_ARCH(loongarch)
ENTRY(_start)

/* File: contest/loongarch/linker.ld
 * Purpose: Load address and section layout of the placeholder kernel-la ELF.
 *
 * The address is the one QEMU's LoongArch virt machine loads a `-kernel` ELF
 * at.  Keeping it in a script rather than on the rustc command line makes the
 * ELF self describing: the runner only names the file, not a load address.
 */

SECTIONS
{
    . = 0x9000000000200000;
    .text : { *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    .bss : { *(.bss .bss.*) }
    /DISCARD/ : { *(.eh_frame .note.GNU-stack) }
}
