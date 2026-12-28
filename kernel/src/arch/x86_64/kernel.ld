/* The kernel for PCs. It runs at any multiple of 2 MiB; the loader (`loader/`) corrects the
   addresses in it. Each kind of memory begins at a multiple of 2 MiB, for hardware W^X. */
ENTRY(_start)

PHDRS
{
    text    PT_LOAD FLAGS(5);
    rodata  PT_LOAD FLAGS(4);
    data    PT_LOAD FLAGS(6);
    dynamic PT_DYNAMIC FLAGS(4);
}

SECTIONS
{
    . = 0;
    __kernel_start = .;
    .text     : { *(.text .text.*) } :text

    . = ALIGN(2M);
    __rodata_start = .;
    .rodata   : { *(.rodata .rodata.*) } :rodata
    .dynsym   : { *(.dynsym) } :rodata
    .gnu.hash : { *(.gnu.hash) } :rodata
    .hash     : { *(.hash) } :rodata
    .dynstr   : { *(.dynstr) } :rodata
    .rela.dyn : { *(.rela .rela.*) } :rodata

    . = ALIGN(2M);
    __data_start = .;
    .data     : { *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) *(.data .data.*) } :data
    .dynamic  : { *(.dynamic) } :data :dynamic
    .bss      : { *(COMMON) *(.bss .bss.*) } :data

    /DISCARD/ : { *(.eh_frame*) *(.note .note.*) *(.comment*) }
}
