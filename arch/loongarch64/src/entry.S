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
 * builds a 560-byte frame with all 32 registers plus ERA/PRMD/ESTAT/BADV,
 * the 32 float registers, FCSR0 and the eight condition flags on a
 * kernel stack, passes that frame and the exception code to Rust, and restores
 * from the same frame before `ertn`.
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
       so PC matches the addresses the linker gave every symbol.

       `la.local` is PC-relative, so on its own it names wherever this already
       runs.  QEMU 10.0 enters at the link address and 10.2 at the physical
       one; or-ing the window's base in reaches the window from both. */
    la.local $t0, 1f
    li.d $t1, 0x9000000000000000
    or $t0, $t0, $t1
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
    /* EUEN.FPE: the float unit on, for programs and for the trap path that
       saves their float registers.  The contest's glibc and lua compute in
       them, and with the unit off their first float instruction raised FPD. */
    li.w $t0, 1
    csrwr $t0, 0x2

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
   dispatcher receives it as the second argument.

   LoongArch switches no stack and saves no register on an exception, so the
   entry decides where the frame goes, and PRMD.PPLV, which the hardware set
   before the first instruction here, is what it decides from:

   - From a program, `$sp` is a ring-3 pointer the kernel must not write
     through.  The frame goes at the top of `trap_stack`, which is empty: a
     program runs only after every earlier handler has returned or has handed
     its frame to the task that resumes.
   - From the kernel, `$sp` is already a kernel stack and somebody's frames are
     live on it.  The new frame goes directly below them.

   The second case is not rare.  A sleeping program's `nanosleep` waits for its
   wake **inside** the handler, on `trap_stack`, with interrupts on.  This entry
   used to restart at `trap_stack_top` and fill one global frame whatever was
   interrupted, so the timer that ended the sleep wrote over the waiting
   handler's return address and over the frame it was about to resume from, and
   the kernel returned to address zero.

   KS0 and KS1 (CSR 0x30 and 0x31) hold `$sp` and `$t0` while the entry has no
   register of its own.  They need no nesting: the hardware clears CRMD.IE when
   it takes an exception, the entry touches only the direct-mapped kernel
   stack, and both are consumed before Rust can turn interrupts back on. */
.global trap_entry
trap_entry:
    csrwr $sp, 0x30
    csrwr $t0, 0x31
    csrrd $t0, 0x1
    andi $t0, $t0, 3
    bnez $t0, 1f
    csrrd $sp, 0x30
    b 2f
1:  la.local $sp, trap_stack_top
2:  addi.d $sp, $sp, -560

    /* `$r3` is `$sp` and `$r12` is `$t0`; their real values are in KS0/KS1. */
    st.d $zero, $sp, 0
    st.d $r1, $sp, 8
    st.d $r2, $sp, 16
    st.d $r4, $sp, 32
    st.d $r5, $sp, 40
    st.d $r6, $sp, 48
    st.d $r7, $sp, 56
    st.d $r8, $sp, 64
    st.d $r9, $sp, 72
    st.d $r10, $sp, 80
    st.d $r11, $sp, 88
    st.d $r13, $sp, 104
    st.d $r14, $sp, 112
    st.d $r15, $sp, 120
    st.d $r16, $sp, 128
    st.d $r17, $sp, 136
    st.d $r18, $sp, 144
    st.d $r19, $sp, 152
    st.d $r20, $sp, 160
    st.d $r21, $sp, 168
    st.d $r22, $sp, 176
    st.d $r23, $sp, 184
    st.d $r24, $sp, 192
    st.d $r25, $sp, 200
    st.d $r26, $sp, 208
    st.d $r27, $sp, 216
    st.d $r28, $sp, 224
    st.d $r29, $sp, 232
    st.d $r30, $sp, 240
    st.d $r31, $sp, 248
    csrrd $t0, 0x30
    st.d $t0, $sp, 24
    csrrd $t0, 0x31
    st.d $t0, $sp, 96

    /* ERA, PRMD, ESTAT and BADV.  ECODE lives in ESTAT bits 16-21. */
    csrrd $t0, 0x6
    st.d $t0, $sp, 256
    csrrd $t0, 0x1
    st.d $t0, $sp, 264
    csrrd $t0, 0x5
    st.d $t0, $sp, 272
    srli.d $a1, $t0, 16
    andi $a1, $a1, 0x3f
    csrrd $t0, 0x7
    st.d $t0, $sp, 280

    /* The float state: registers, FCSR0, and the eight condition flags packed
       into one word.  Every integer register is saved, so `$t0` and `$t1` are
       free to spend. */
    fst.d $f0, $sp, 288
    fst.d $f1, $sp, 296
    fst.d $f2, $sp, 304
    fst.d $f3, $sp, 312
    fst.d $f4, $sp, 320
    fst.d $f5, $sp, 328
    fst.d $f6, $sp, 336
    fst.d $f7, $sp, 344
    fst.d $f8, $sp, 352
    fst.d $f9, $sp, 360
    fst.d $f10, $sp, 368
    fst.d $f11, $sp, 376
    fst.d $f12, $sp, 384
    fst.d $f13, $sp, 392
    fst.d $f14, $sp, 400
    fst.d $f15, $sp, 408
    fst.d $f16, $sp, 416
    fst.d $f17, $sp, 424
    fst.d $f18, $sp, 432
    fst.d $f19, $sp, 440
    fst.d $f20, $sp, 448
    fst.d $f21, $sp, 456
    fst.d $f22, $sp, 464
    fst.d $f23, $sp, 472
    fst.d $f24, $sp, 480
    fst.d $f25, $sp, 488
    fst.d $f26, $sp, 496
    fst.d $f27, $sp, 504
    fst.d $f28, $sp, 512
    fst.d $f29, $sp, 520
    fst.d $f30, $sp, 528
    fst.d $f31, $sp, 536
    movfcsr2gr $t0, $fcsr0
    st.d $t0, $sp, 544
    movcf2gr $t0, $fcc0
    movcf2gr $t1, $fcc1
    slli.d $t1, $t1, 1
    or $t0, $t0, $t1
    movcf2gr $t1, $fcc2
    slli.d $t1, $t1, 2
    or $t0, $t0, $t1
    movcf2gr $t1, $fcc3
    slli.d $t1, $t1, 3
    or $t0, $t0, $t1
    movcf2gr $t1, $fcc4
    slli.d $t1, $t1, 4
    or $t0, $t0, $t1
    movcf2gr $t1, $fcc5
    slli.d $t1, $t1, 5
    or $t0, $t0, $t1
    movcf2gr $t1, $fcc6
    slli.d $t1, $t1, 6
    or $t0, $t0, $t1
    movcf2gr $t1, $fcc7
    slli.d $t1, $t1, 7
    or $t0, $t0, $t1
    st.d $t0, $sp, 552

    move $a0, $sp
    bl loongarch64_trap_dispatch

    /* One restore path, whatever the handler wrote into the frame.  From the
       write of ERA to `ertn`, an interrupt would replace ERA and PRMD with its
       own, so CRMD.IE is cleared first; `ertn` sets it again from PRMD.PIE. */
    li.w $t0, 4
    csrxchg $zero, $t0, 0x0
    ld.d $t0, $sp, 256
    csrwr $t0, 0x6
    ld.d $t0, $sp, 264
    csrwr $t0, 0x1

    /* The float state back, before the integer registers overwrite `$t0`
       and `$t1`. */
    fld.d $f0, $sp, 288
    fld.d $f1, $sp, 296
    fld.d $f2, $sp, 304
    fld.d $f3, $sp, 312
    fld.d $f4, $sp, 320
    fld.d $f5, $sp, 328
    fld.d $f6, $sp, 336
    fld.d $f7, $sp, 344
    fld.d $f8, $sp, 352
    fld.d $f9, $sp, 360
    fld.d $f10, $sp, 368
    fld.d $f11, $sp, 376
    fld.d $f12, $sp, 384
    fld.d $f13, $sp, 392
    fld.d $f14, $sp, 400
    fld.d $f15, $sp, 408
    fld.d $f16, $sp, 416
    fld.d $f17, $sp, 424
    fld.d $f18, $sp, 432
    fld.d $f19, $sp, 440
    fld.d $f20, $sp, 448
    fld.d $f21, $sp, 456
    fld.d $f22, $sp, 464
    fld.d $f23, $sp, 472
    fld.d $f24, $sp, 480
    fld.d $f25, $sp, 488
    fld.d $f26, $sp, 496
    fld.d $f27, $sp, 504
    fld.d $f28, $sp, 512
    fld.d $f29, $sp, 520
    fld.d $f30, $sp, 528
    fld.d $f31, $sp, 536
    ld.d $t0, $sp, 544
    movgr2fcsr $fcsr0, $t0
    ld.d $t0, $sp, 552
    movgr2cf $fcc0, $t0
    srli.d $t1, $t0, 1
    movgr2cf $fcc1, $t1
    srli.d $t1, $t0, 2
    movgr2cf $fcc2, $t1
    srli.d $t1, $t0, 3
    movgr2cf $fcc3, $t1
    srli.d $t1, $t0, 4
    movgr2cf $fcc4, $t1
    srli.d $t1, $t0, 5
    movgr2cf $fcc5, $t1
    srli.d $t1, $t0, 6
    movgr2cf $fcc6, $t1
    srli.d $t1, $t0, 7
    movgr2cf $fcc7, $t1

    ld.d $r1, $sp, 8
    ld.d $r2, $sp, 16
    ld.d $r4, $sp, 32
    ld.d $r5, $sp, 40
    ld.d $r6, $sp, 48
    ld.d $r7, $sp, 56
    ld.d $r8, $sp, 64
    ld.d $r9, $sp, 72
    ld.d $r10, $sp, 80
    ld.d $r11, $sp, 88
    ld.d $r12, $sp, 96
    ld.d $r13, $sp, 104
    ld.d $r14, $sp, 112
    ld.d $r15, $sp, 120
    ld.d $r16, $sp, 128
    ld.d $r17, $sp, 136
    ld.d $r18, $sp, 144
    ld.d $r19, $sp, 152
    ld.d $r20, $sp, 160
    ld.d $r21, $sp, 168
    ld.d $r22, $sp, 176
    ld.d $r23, $sp, 184
    ld.d $r24, $sp, 192
    ld.d $r25, $sp, 200
    ld.d $r26, $sp, 208
    ld.d $r27, $sp, 216
    ld.d $r28, $sp, 224
    ld.d $r29, $sp, 232
    ld.d $r30, $sp, 240
    ld.d $r31, $sp, 248
    /* Last, because every load above used it as the base. */
    ld.d $r3, $sp, 24
    ertn

/* Turn interrupts on and stop until one arrives, then turn them off again.

   `idle` and the write that enables interrupts are two instructions, and an
   interrupt already pending is taken between them.  Its handler would return
   to `idle`, which then waits for the interrupt after it: a wake served late.
   So the trap path looks at where it came from: an interrupt whose ERA is in
   [idle_region_start, idle_region_end) returns to the end of the region
   instead.  Linux's `__arch_cpu_idle` does the
   same.  `resume_after_idle` in trap.rs is the other half. */
.global loongarch64_idle
loongarch64_idle:
    li.w $t0, 4
    move $t1, $t0
.global idle_region_start
idle_region_start:
    csrxchg $t1, $t0, 0x0
    idle 0
.global idle_region_end
idle_region_end:
    csrxchg $zero, $t0, 0x0
    ret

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
