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

/* VGA 文本缓冲区各列（@mmio 直接访问不同物理地址，每字符 2 字节：属性|ASCII） */
/* axlang 不支持从整数地址构造指针，故用多个宏映射不同列的物理地址 */
#define kernel__VGA_COL_0 (*(volatile uint16_t*)(0xB8000u))
#define kernel__VGA_COL_1 (*(volatile uint16_t*)(0xB8002u))
#define kernel__VGA_COL_2 (*(volatile uint16_t*)(0xB8004u))
#define kernel__VGA_COL_3 (*(volatile uint16_t*)(0xB8006u))
#define kernel__VGA_COL_4 (*(volatile uint16_t*)(0xB8008u))
#define kernel__VGA_COL_5 (*(volatile uint16_t*)(0xB800Au))
#define kernel__VGA_COL_6 (*(volatile uint16_t*)(0xB800Cu))
#define kernel__VGA_COL_7 (*(volatile uint16_t*)(0xB800Eu))
#define kernel__VGA_COL_8 (*(volatile uint16_t*)(0xB8010u))
#define kernel__VGA_COL_9 (*(volatile uint16_t*)(0xB8012u))

/* 串口 COM1 数据寄存器（0x3F8，用于 -nographic 终端输出） */
#define SERIAL_DATA 0x3F8

static int64_t kernel__cursor_pos = 0;

/* 写入一个字符到 VGA 缓冲第 0 列（演示 @mmio 直接硬件写入） */
static void kernel__vga_putc(int64_t p_ch, int64_t p_attr) {
    kernel__VGA_COL_0 = (uint16_t)(((p_attr << 8) | p_ch));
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

/* 清屏：将前 10 列填充为空格（黑底白字，0x0F20）
 * 受限于 axlang 不支持从整数地址构造指针，无法用指针遍历 VGA_SIZE 个位置；
 * 此处逐列写入演示 @mmio 多地址访问能力。 */
static void kernel__vga_clear(void) {
    kernel__VGA_COL_0 = (uint16_t)(0x0F20);
    kernel__VGA_COL_1 = (uint16_t)(0x0F20);
    kernel__VGA_COL_2 = (uint16_t)(0x0F20);
    kernel__VGA_COL_3 = (uint16_t)(0x0F20);
    kernel__VGA_COL_4 = (uint16_t)(0x0F20);
    kernel__VGA_COL_5 = (uint16_t)(0x0F20);
    kernel__VGA_COL_6 = (uint16_t)(0x0F20);
    kernel__VGA_COL_7 = (uint16_t)(0x0F20);
    kernel__VGA_COL_8 = (uint16_t)(0x0F20);
    kernel__VGA_COL_9 = (uint16_t)(0x0F20);
    kernel__cursor_pos = 0LL;
}

/* 输出启动信息到 VGA（逐字符，不依赖 std.string 遍历）
 * freestanding 子集下 std.string 无 len()/at()，故采用逐字符 @mmio 写入。
 * "Axlang" - 黑底白字 (0x0F 高字节)
 *   'A' = 0x41, 'x' = 0x78, 'l' = 0x6C, 'a' = 0x61, 'n' = 0x6E, 'g' = 0x67 */
static void kernel__vga_print_boot_msg(void) {
    kernel__VGA_COL_0 = (uint16_t)(0x0F41);  /* 'A' */
    kernel__VGA_COL_1 = (uint16_t)(0x0F78);  /* 'x' */
    kernel__VGA_COL_2 = (uint16_t)(0x0F6C);  /* 'l' */
    kernel__VGA_COL_3 = (uint16_t)(0x0F61);  /* 'a' */
    kernel__VGA_COL_4 = (uint16_t)(0x0F6E);  /* 'n' */
    kernel__VGA_COL_5 = (uint16_t)(0x0F67);  /* 'g' */
    kernel__cursor_pos = 6LL;
}

/* 内核主入口：由 boot.s 跳转至此（保护模式，分页已关闭或已设置恒等映射） */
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
