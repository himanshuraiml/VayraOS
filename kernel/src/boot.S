/* ARM64 (aarch64) bare-metal boot stub for NEW_OS (QEMU `virt`). */
.section .text.boot
.global _start

_start:
    /* Preserve incoming Device Tree Blob (DTB) pointer passed in x0. */
    mov     x19, x0

    /* Firmware normally starts one core and `smp.rs` starts the rest. If it started
       all of them, park everything but core 0. */
    mrs     x1, mpidr_el1
    and     x1, x1, #0xffffff
    cbz     x1, .Lcheck_el

.Lpark:
    wfe
    b       .Lpark

.Lcheck_el:
    /* If firmware/QEMU entered at EL2, drop safely to EL1h before touching EL1 regs. */
    mrs     x1, CurrentEL
    and     x1, x1, #0b1100
    cmp     x1, #0b1000
    b.ne    .Lel1_entry

    /* Configure EL1 execution state as AArch64 (HCR_EL2.RW = 1). */
    mov     x1, #(1 << 31)
    msr     hcr_el2, x1

    /* Give EL1 the interrupt controller registers and the timers. */
    mov     x1, #0xf
    msr     S3_4_C12_C9_5, x1       /* ICC_SRE_EL2 */
    isb
    mov     x1, #3
    msr     cnthctl_el2, x1
    msr     cntvoff_el2, xzr

    /* Return to EL1h with DAIF interrupts masked (0x3c5). */
    mov     x1, #0x3c5
    msr     spsr_el2, x1
    adr     x1, .Lel1_entry
    msr     elr_el2, x1
    eret

.Lel1_entry:
    /* Enable FP/SIMD (NEON) at EL1 (CPACR_EL1.FPEN = 0b11) so Rust code never traps with EC=0x07. */
    mov     x1, #(3 << 20)
    msr     cpacr_el1, x1
    isb

    /* Initialize 16-byte aligned boot stack pointer. */
    ldr     x1, =__stack_top
    mov     sp, x1

    /* The loader wrote the kernel through its caches, and until the MMU is on this CPU
       reads and writes past them: bring both to the same state first. */
    ldr     x1, =__kernel_start
    ldr     x2, =__kernel_end
    mrs     x3, ctr_el0
    ubfx    x3, x3, #16, #4         /* log2 of the smallest data cache line in words */
    mov     x4, #4
    lsl     x3, x4, x3
.Lcache_loop:
    dc      civac, x1
    add     x1, x1, x3
    cmp     x1, x2
    b.lo    .Lcache_loop
    dsb     sy

    /* Zero-initialize .bss section (8 bytes at a time). */
    ldr     x1, =__bss_start
    ldr     x2, =__bss_end
.Lbss_loop:
    cmp     x1, x2
    b.hs    .Lbss_done
    str     xzr, [x1], #8
    b       .Lbss_loop

.Lbss_done:
    /* Real processors allow neither locks nor unaligned access without the MMU, and
       `kernel_main` uses both. */
    bl      early_init

    /* Pass preserved DTB pointer as first argument (x0) to Rust kernel entry. */
    mov     x0, x19
    bl      kernel_main

    /* If kernel_main ever returns, sleep indefinitely. */
.Lhalt:
    wfi
    b       .Lhalt
