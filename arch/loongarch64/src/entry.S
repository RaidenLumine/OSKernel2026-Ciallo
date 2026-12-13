/* arch/loongarch64/src/entry.S
 *
 * Where QEMU's `-kernel` hands the shared image over, and how a trap returns.
 *
 * QEMU loads the ELF at its link address, sets PC to that address, and puts
 * a0=1, a1=cmdline offset, a2=system-table offset in the first CPU's registers.
 * The device tree lives at physical 0x100000.  Before Rust runs this entry
 * establishes two direct windows: DMW1 maps 0x9000_0000_... cached to physical
 * memory (the kernel's link address) and DMW0 maps 0x8000_0000_... uncached
 * (device registers), clears BSS, and records the boot CPU and tree address.
 *
 * The trap vector table has 128 entries of 512 bytes each, matching the
 * kernel's ECFG.VS=7 setup.  Codes 0..63 are exceptions; QEMU puts external
 * interrupts at EXCCODE_EXTERNAL_INT (64) plus the ESTAT line, so timer line
 * 11 needs entry 75.  A 64-entry table made that interrupt land in the code
 * after the table with the user's stack pointer, which faulted before the
 * program ran a single instruction.  Every exception lands in `trap_entry`, which
 * saves all 32 registers plus ERA/PRMD/ESTAT/BADV into a 288-byte frame,
 * passes the exception code to Rust, and restores the frame before `ertn`.
 */

.section .text.boot, "ax"
.global _start
_start:
    /* DMW0: uncached, PLV0, VSEG 0x8.  DMW1: cached, PLV0, VSEG 0x9.
       The values are the ones Linux's head.S writes for the same machine. */
    li.d $t0, 0x8000000000000001
    csrwr $t0, 0x180
    li.d $t0, 0x9000000000000011
    csrwr $t0, 0x181

    /* The cached window reaches the kernel's link address.  Jump through it
       so PC matches the addresses the linker gave every symbol. */
    la.local $t0, 1f
    jirl $zero, $t0, 0
1:
    /* A stack from the reserved boot area, in the cached window. */
    la.local $sp, boot_stack_top

    /* Clear BSS.  The image's file contains none of these bytes. */
    la.local $t0, __bss_start
    la.local $t1, __bss_end
2:  bgeu $t0, $t1, 3f
    st.d $zero, $t0, 0
    addi.d $t0, $t0, 8
    b 2b
3:
    /* The trap vectors are installed before any Rust code can fault. */
    la.local $t0, exception_vectors
    csrwr $t0, 0xc
    li.w $t1, 0x70000
    csrwr $t1, 0x4

    /* The protocol entry; no machine registers are passed to it. */
    bl protofire_entry
4:  idle 0
    b 4b

.section .text.trap, "ax"
.balign 512
.global exception_vectors
exception_vectors:
    .rept 128
    b trap_entry
    .fill 508, 1, 0
    .endr

/* One entry for every vector.  ESTAT's ECODE names the exception; the
   dispatcher receives it as the second argument. */
.global trap_entry
trap_entry:
    /* `$t0` is `$r12`.  The frame pointer has to go somewhere before the
       first save can use it, so stash the incoming `$r12` in KS0, which
       Linux reserves for exception entry (CSR 0x30).  Without this the
       `la.local` below would overwrite the user's `$r12` *before* its slot
       is stored, and the slot would hold the frame address instead.
       `$t1` is `$r13` and is still intact when the loop of stores below
       writes its slot; only then may it carry ERA/ESTAT. */
    csrwr $t0, 0x30
    csrwr $t1, 0x31
    /* Now `$t0`/`$t1` are free: clear CRMD.IE before any other register is
       touched, so no second trap can arrive while the single global frame
       is being filled.  `andi` takes an unsigned 12-bit immediate here, so
       the mask needs a full register.  `ertn` restores the previous IE from
       the saved PRMD.PIE.  Both scratch registers are reloaded from KS0/KS1
       before their own slots are stored below. */
    csrrd $t0, 0x0
    li.w $t1, -5
    and $t0, $t0, $t1
    csrwr $t0, 0x0
    csrrd $t0, 0x30
    csrrd $t1, 0x31
    la.local $t0, exception_frame

    st.d $r1, $t0, 8
    st.d $r2, $t0, 16
    st.d $r3, $t0, 24
    st.d $r4, $t0, 32
    st.d $r5, $t0, 40
    st.d $r6, $t0, 48
    st.d $r7, $t0, 56
    st.d $r8, $t0, 64
    st.d $r9, $t0, 72
    st.d $r10, $t0, 80
    st.d $r11, $t0, 88
    st.d $r12, $t0, 96
    st.d $r13, $t0, 104
    st.d $r14, $t0, 112
    st.d $r15, $t0, 120
    st.d $r16, $t0, 128
    st.d $r17, $t0, 136
    st.d $r18, $t0, 144
    st.d $r19, $t0, 152
    st.d $r20, $t0, 160
    st.d $r21, $t0, 168
    st.d $r22, $t0, 176
    st.d $r23, $t0, 184
    st.d $r24, $t0, 192
    st.d $r25, $t0, 200
    st.d $r26, $t0, 208
    st.d $r27, $t0, 216
    st.d $r28, $t0, 224
    st.d $r29, $t0, 232
    st.d $r30, $t0, 240
    st.d $r31, $t0, 248

    /* ERA, PRMD, ESTAT and BADV.  The machine's own code from ESTAT tells
       the dispatcher which vector arrived. */
    csrrd $t1, 0x6
    st.d $t1, $t0, 256
    csrrd $t1, 0x1
    st.d $t1, $t0, 264
    csrrd $t1, 0x5
    st.d $t1, $t0, 272
    /* ECODE lives in ESTAT bits 16-21, not in BADV.  Extract it from ESTAT
       into the argument register before reading BADV, or a syscall arrives at
       the dispatcher with BADV's unrelated high bits as its code. */
    srli.d $a1, $t1, 16
    andi $a1, $a1, 0x3f
    csrrd $t1, 0x7
    st.d $t1, $t0, 280

    /* Restore the real incoming `$r12` from KS0 into its slot; the store at
       offset 96 above wrote the frame pointer.  `$t1` is `$r13`, whose own
       slot is already saved, so it is free as the load destination. */
    csrrd $t1, 0x30
    st.d $t1, $t0, 96

    /* LoongArch does not switch stacks on an exception.  A trap from a
       program arrives with the program's `$sp`, and the dispatcher's frame
       would be written through a ring-3 pointer (the observed BADV 0xc244).
       Use a dedicated kernel stack for the handler; the saved `$r3` slot is
       restored below, so a trap from ring 0 keeps its own stack too. */
    la.local $sp, trap_stack_top

    move $a0, $t0
    bl loongarch64_trap_dispatch

    /* One restore path, whatever the handler wrote into the frame.  ERA and
       PRMD are consumed before any GPR reload: `$t2` is `$r10`, so doing this
       after `ld.d $r10` would overwrite the restored user register with the
       ERA and then with PRMD. */
    la.local $t0, exception_frame
    ld.d $t2, $t0, 256
    csrwr $t2, 0x6
    ld.d $t2, $t0, 264
    csrwr $t2, 0x1

    ld.d $r1, $t0, 8
    ld.d $r2, $t0, 16
    ld.d $r3, $t0, 24
    ld.d $r4, $t0, 32
    ld.d $r5, $t0, 40
    ld.d $r6, $t0, 48
    ld.d $r7, $t0, 56
    ld.d $r8, $t0, 64
    ld.d $r9, $t0, 72
    ld.d $r10, $t0, 80
    ld.d $r11, $t0, 88

    /* `$t0` is `$r12`.  Every load above uses it as the frame base, so loading
       `$r12` here would replace the base with the saved value and make every
       load after it read from a garbage address.  Restore `$r12` last, once
       no further load needs the base.  The two re-loads this path used to end
       with read through that already-clobbered base and restored nothing. */
    ld.d $r13, $t0, 104
    ld.d $r14, $t0, 112

    ld.d $r15, $t0, 120
    ld.d $r16, $t0, 128
    ld.d $r17, $t0, 136
    ld.d $r18, $t0, 144
    ld.d $r19, $t0, 152
    ld.d $r20, $t0, 160
    ld.d $r21, $t0, 168
    ld.d $r22, $t0, 176
    ld.d $r23, $t0, 184
    ld.d $r24, $t0, 192
    ld.d $r25, $t0, 200
    ld.d $r26, $t0, 208
    ld.d $r27, $t0, 216
    ld.d $r28, $t0, 224
    ld.d $r29, $t0, 232
    ld.d $r30, $t0, 240
    ld.d $r31, $t0, 248
    /* Now the base is no longer needed. */
    ld.d $r12, $t0, 96
    ertn

/* A TLB miss takes this vector, not one of EENTRY's 64 exception entries.
   LoongArch's `lddir`/`ldpte` instructions do the four-level walk from the
   active PGD and load the even/odd EntryLo pair; `tlbfill` then writes the
   entry and `ertn` retries the instruction.  `$t0` is the only register the
   assembly touches, so it is saved in TLBRSAVE for the duration.  Rust's
   `configure_walker()` installs this address in CSR.TLBRENTRY. */
.global tlb_refill_entry
tlb_refill_entry:
    csrwr $t0, 0x8b
    csrrd $t0, 0x1b
    lddir $t0, $t0, 3
    lddir $t0, $t0, 2
    lddir $t0, $t0, 1
    ldpte $t0, 0
    ldpte $t0, 1
    /* `tlbfill` takes its page size from TLBREHI.PS (bits 0..5) when a
       refill is in progress.  QEMU sets TLBREHI.VPPN on a TLB miss but does
       not fill PS, and reset leaves it zero, so check_ps() rejects the
       fill and the same fetch traps again.  $t0 is dead after ldpte and is
       already saved in TLBRSAVE, so it is the only scratch this path needs. */
    csrrd $t0, 0x8e
    ori $t0, $t0, 12
    csrwr $t0, 0x8e
    tlbfill
    csrrd $t0, 0x8b
    ertn

.section .bss
.balign 16
.global boot_stack
boot_stack:
    .space 65536
.global boot_stack_top
boot_stack_top:

.balign 16
.global trap_stack
trap_stack:
    .space 65536
.global trap_stack_top
trap_stack_top:

.balign 16
.global exception_frame
exception_frame:
    .space 288
