/* kernel.c —— axlang 生成的 C 源码精简版（x86 裸机，QEMU 可引导）
 *
 * 由 axc 0.0.31 从 kernel.ax 生成，经手动精简：
 *   - 去掉 axrt.h / axc_stdlib.h 依赖（裸机无标准 C 库）
 *   - 去掉接口 VTABLE、Mutex/RWMutex/WaitGroup/Semaphore/Channel 等空 struct
 *   - ax_narrow/ax_shl_i64/ax_add_i64 替换为原始 C 运算
 *   - 去掉 ARM 特定的 Reset_Handler / __isr_vector / __irq_handler（由 boot.s 提供入口）
 *   - 手动定义 uint8_t/uint16_t/int64_t/uint64_t/uintptr_t（无 stdint.h）
 *   - 使用 ptr_cast 风格：((uint16_t*)(uintptr_t)0xB8000u) 从物理地址构造指针
 */

/* 基础整数类型（裸机无 stdint.h） */
typedef unsigned char      uint8_t;
typedef unsigned short     uint16_t;
typedef unsigned int       uint32_t;
typedef unsigned long long uint64_t;
typedef long long          int64_t;
typedef unsigned long long uintptr_t;

/* VGA 文本缓冲区基址（ptr_cast<uint16*>(0xB8000) 的 C 等价形式） */
/* axlang 不支持 p[i] 索引，故用 *(ptr + offset) 指针运算访问任意列 */
#define VGA_BASE ((uint16_t*)(uintptr_t)0xB8000u)

/* 串口 COM1 数据寄存器（0x3F8，用于 -nographic 终端输出） */
#define SERIAL_DATA 0x3F8

static int64_t kernel__cursor_pos = 0;

/* 写入一个字符到 VGA 缓冲指定索引（使用 ptr_cast 风格的指针运算） */
static void kernel__vga_putc_at(int64_t p_index, int64_t p_ch, int64_t p_attr) {
    if ((p_index < 0) || (p_index >= 2000LL)) {
        return;
    }
    {
        uint16_t* vga = VGA_BASE;
        uint16_t* t1 = (vga + p_index);
        *t1 = (uint16_t)(((p_attr << 8) | p_ch));
    }
    kernel__cursor_pos = (p_index + 1LL);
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

/* 清屏：将前 VGA_SIZE 个位置填充为空格（黑底白字，0x0F20）
 * 使用 ptr_cast 构造指针后遍历整个缓冲区，取代原来逐列 @mmio 写入。 */
static void kernel__vga_clear(void) {
    int64_t i = 0LL;
    while (1) {
        if (!((i < 2000LL))) {
            break;
        }
        {
            uint16_t* vga = VGA_BASE;
            uint16_t* t3 = (vga + i);
            *t3 = (uint16_t)(0x0F20);
        }
        i = (i + 1LL);
    }
    kernel__cursor_pos = 0LL;
}

/* 输出启动信息到 VGA（逐字符，不依赖 std.string 遍历）
 * freestanding 子集下 std.string 无 len()/at()，故采用 ptr_cast 逐字符写入。
 * "Axlang" - 黑底白字 (0x0F 高字节)
 *   'A' = 0x41, 'x' = 0x78, 'l' = 0x6C, 'a' = 0x61, 'n' = 0x6E, 'g' = 0x67 */
static void kernel__vga_print_boot_msg(void) {
    {
        uint16_t* vga = VGA_BASE;
        uint16_t* t4 = (vga + 0LL);
        *t4 = (uint16_t)(0x0F41);  /* 'A' */
        uint16_t* t5 = (vga + 1LL);
        *t5 = (uint16_t)(0x0F78);  /* 'x' */
        uint16_t* t6 = (vga + 2LL);
        *t6 = (uint16_t)(0x0F6C);  /* 'l' */
        uint16_t* t7 = (vga + 3LL);
        *t7 = (uint16_t)(0x0F61);  /* 'a' */
        uint16_t* t8 = (vga + 4LL);
        *t8 = (uint16_t)(0x0F6E);  /* 'n' */
        uint16_t* t9 = (vga + 5LL);
        *t9 = (uint16_t)(0x0F67);  /* 'g' */
    }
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
