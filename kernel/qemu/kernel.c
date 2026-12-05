/* kernel.c —— axlang 生成的 C 源码精简版（x86 裸机，QEMU 可引导）
 *
 * 由 axc 0.0.31 从 kernel.ax 生成，经手动精简：
 *   - 去掉 axrt.h / axc_stdlib.h 依赖（裸机无标准 C 库）
 *   - 去掉接口 VTABLE、Mutex/RWMutex/WaitGroup/Semaphore/Channel 等空 struct
 *   - ax_narrow/ax_shl_i64/ax_add_i64 替换为原始 C 运算
 *   - 去掉 ARM 特定的 Reset_Handler / __isr_vector / __irq_handler（由 boot.s 提供入口）
 *   - 手动定义 uint8_t/uint16_t/int64_t/uint64_t（无 stdint.h）
 */

/* 基础整数类型（裸机无 stdint.h） */
typedef unsigned char      uint8_t;
typedef unsigned short     uint16_t;
typedef unsigned int       uint32_t;
typedef unsigned long long uint64_t;
typedef long long          int64_t;

/* VGA 文本缓冲区（0xB8000，文本模式 80x25，16 色） */
#define kernel__VGA_MEM (*(volatile uint16_t*)(0xB8000u))
/* 串口 COM1 数据寄存器（0x3F8，用于 -nographic 终端输出） */
#define SERIAL_DATA 0x3F8
static int64_t kernel__cursor_pos = 0;

/* 写入一个字符到 VGA 缓冲当前光标位置 */
static void kernel__vga_putc(int64_t p_ch, int64_t p_attr) {
    kernel__VGA_MEM = (uint16_t)(((p_attr << 8) | p_ch));
    kernel__cursor_pos = (kernel__cursor_pos + 1);
    if ((kernel__cursor_pos >= 2000LL)) {
        kernel__cursor_pos = 0LL;
    }
}

/* 向串口 COM1 写入一个字符（端口 I/O，outb 指令）
 * outb 要求 8-bit 源值在 AL，16-bit 端口在 DX；ch 用 uint8_t、port 用 uint16_t
 * 避免 GCC 报 "inconsistent operand constraints" / "operand type mismatch for `out'" */
static void kernel__serial_putc(uint8_t ch) {
    uint16_t port = (uint16_t)SERIAL_DATA;
    asm volatile("outb %0, %1" : : "a"(ch), "d"(port));
}

/* 向串口 COM1 写入以 NUL 结尾的字符串 */
static void kernel__serial_puts(const char* s) {
    while (*s) {
        kernel__serial_putc((uint8_t)*s);
        s++;
    }
}

/* 清屏：将第 0 列置空格（黑底白字，0x0F20） */
static void kernel__vga_clear(void) {
    kernel__VGA_MEM = (uint16_t)(3872LL);
    kernel__cursor_pos = 0LL;
}

/* 输出启动标记：'A' (0x41)，黑底白字 */
static void kernel__vga_print_boot_msg(void) {
    kernel__VGA_MEM = (uint16_t)(3905LL);  /* 0x0F41 */
    kernel__cursor_pos = 1LL;
}

/* 内核主入口：由 boot.s 跳转至此 */
int64_t kernel__kernel_main(void) {
    kernel__vga_clear();
    kernel__vga_print_boot_msg();

    /* 串口输出启动信息（可在 QEMU -nographic -serial stdio 中看到） */
    kernel__serial_puts("axlang bare-metal kernel OK\r\n");

    /* 空闲循环：hlt 等待中断 */
    while (1) {
        asm volatile("hlt");
    }
    return 0LL;
}

/* _start 由 boot.s 提供并跳转到 kernel__kernel_main */
