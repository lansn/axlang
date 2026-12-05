.intel_syntax noprefix
.code32
.section .text
.global _start

.extern kernel__kernel_main

_start:
    mov esp, 0x90000
    mov ebp, 0x90000
    cli
    cld
    call kernel__kernel_main

.hang:
    hlt
    jmp .hang
