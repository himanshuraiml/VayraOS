/* User programs load at abi::syscall::layout::IMAGE_BASE, one page-aligned
   segment per permission so code is never writable. */
ENTRY(_start)

PHDRS
{
    text   PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data   PT_LOAD FLAGS(6);
    stack  0x6474e551 FLAGS(6);
}

SECTIONS
{
    . = 0x4000010000;
    .text   : { *(.text .text.*) } :text
    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) *(.got .got.*) } :rodata
    . = ALIGN(4096);
    .data   : { *(.data .data.*) } :data
    .bss    : { *(.bss .bss.*) *(COMMON) } :data
    /* Not loaded: its size tells the kernel how much stack to give (see build.rs). */
    .stack (NOLOAD) : { . += DEFINED(STACK_WANTED) ? STACK_WANTED : 0; } :stack
    /DISCARD/ : { *(.eh_frame*) *(.note*) *(.comment*) }
}
