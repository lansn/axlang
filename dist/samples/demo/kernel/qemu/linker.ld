/* linker.ld - x86 bare metal linker script (ELF format, for i386-elf-ld)
 *
 * Memory layout:
 *   0x00000000 - 0x000FFFFF  Low 1MB (BIOS data, IVT, reserved)
 *   0x00100000 -             Kernel load start address (1MB, QEMU -kernel convention)
 *
 * Sections:
 *   .text   Code (boot.s + axlang generated C code)
 *   .rodata Read-only data (string constants, etc.)
 *   .data   Initialized global variables
 *   .bss    Uninitialized global variables
 *
 * Entry point: _start (provided by boot.s)
 *
 * Build:
 *   i386-elf-ld -T linker.ld boot.o kernel.o -o kernel.elf
 *
 * QEMU launch:
 *   qemu-system-i386 -kernel kernel.elf
 */

ENTRY(_start)

SECTIONS
{
    /* Kernel loads from 1MB */
    . = 0x00100000;

    /* Code section */
    .text : {
        *(.text)
        *(.text.*)
        _etext = .;
    }

    /* Read-only data */
    .rodata : {
        *(.rodata)
        *(.rodata.*)
        _erodata = .;
    }

    /* Initialized data */
    .data : {
        *(.data)
        *(.data.*)
        _edata = .;
    }

    /* Uninitialized data (BSS) */
    .bss : {
        *(.bss)
        *(.bss.*)
        *(COMMON)
        _ebss = .;
    }

    /* End marker */
    end = .;

    /DISCARD/ : {
        *(.eh_frame)
        *(.comment)
        *(.note.*)
    }
}
