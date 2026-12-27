/* Linker script for NEW_OS aarch64 microkernel (QEMU `virt` machine). */
ENTRY(_start)

SECTIONS
{
    /* QEMU `virt` RAM starts at 0x4000_0000; 0x4008_0000 leaves room for DTB. */
    . = 0x40080000;

    .text ALIGN(4K) :
    {
        KEEP(*(.text.boot))
        KEEP(*(.text.exceptions))
        *(.text .text.*)
    }

    .rodata ALIGN(4K) :
    {
        *(.rodata .rodata.*)
    }

    /* Place writable .data/.bss/stacks on the next 2 MiB block for hardware W^X! */
    . = ALIGN(2M);

    .data ALIGN(4K) :
    {
        *(.data .data.*)
    }

    .bss ALIGN(4K) :
    {
        __bss_start = .;
        *(COMMON)
        *(.bss .bss.*)
        __bss_end = .;
    }

    /* 64 KiB initial boot stack (grows downward). */
    . = ALIGN(16);
    __stack_bottom = .;
    . += 0x10000;
    __stack_top = .;

    /* End of kernel image + boot stack; page-aligned for FrameAllocator guard. */
    . = ALIGN(4K);
    __kernel_end = .;

    /DISCARD/ :
    {
        *(.eh_frame)
        *(.note .note.*)
    }
}
