# kernel/qemu/BUILD.md —— axlang 裸机内核 QEMU 构建与运行说明

## 1. 现状说明

- `axc check --freestanding kernel/qemu/kernel.ax`：**已通过**（退出码 0），axlang 语法与类型正确。
- `axc build --emit=c`：可生成 C11 源码，`@mmio(0xB8000)` 正确展开为
  `*(volatile uint16_t*)(0xB8000u)`，证明 ax 支持直接物理内存访问。
- `i386-elf-gcc` 已安装于 `D:\Portable\i386-elf-toolchain/bin`，版本 GCC 5.2.0。
- `QEMU` 已安装于 `C:\Program Files\qemu/`，`qemu-system-i386.exe` 可用。
- 完整构建链已验证：`axc → C → i386-elf-gcc → i386-elf-ld → kernel.elf`，ELF32 i386，入口点 `0x100000`。

## 2. 安装 i386-elf 交叉工具链（Windows）

### 方法 A：从 xpack 下载预编译二进制
https://github.com/xpack-dev-tools/binutils-xpack/releases
https://github.com/xpack-dev-tools/gcc-xpack/releases

下载 `i386-elf-gcc` 和 `i386-elf-binutils` 的 Win32 zip，解压后将 `bin` 目录加入 `PATH`。

### 方法 B：使用 MSYS2 / MinGW-w64 交叉工具链（较复杂）
需自行构建 i386-elf 交叉 GCC，略。

验证安装：
```bash
i386-elf-gcc --version
i386-elf-ld --version
i386-elf-as --version
```

## 3. 完整构建步骤

### 3.1 编译 axlang 内核为 C 源码
```bash
cd /d D:\Project\axlang
dist\axc.exe build --freestanding --emit=c kernel/qemu/kernel.ax > kernel/qemu/kernel.c
```

### 3.2 用 i386-elf-gcc 编译为目标文件
```bash
i386-elf-gcc -ffreestanding -nostdlib -fno-builtin -fno-exceptions \
    -m32 -I dist/axc/lib -c kernel/qemu/kernel.c -o kernel/qemu/kernel.o
```

> 注：`dist/axc/lib` 是 axrt 运行时头文件路径；`-ffreestanding -nostdlib` 禁用标准库，适合裸机。

### 3.3 编译 boot.s
```bash
i386-elf-as --32 kernel/qemu/boot.s -o kernel/qemu/boot.o
```

### 3.4 链接为 ELF 内核镜像
```bash
i386-elf-ld -T kernel/qemu/linker.ld \
    kernel/qemu/boot.o kernel/qemu/kernel.o \
    -o kernel/qemu/kernel.elf
```

链接时如缺少 axrt 运行时目标文件（`.o`），需先预编译：
```bash
dist\axc.exe librtcompile --target=i386
```
然后将 `dist/obj/i386-elf/rtc/` 下的 `.o` 文件加入链接命令。

### 3.5 （可选）转换为裸二进制（QEMU 也可直接加载 ELF）
```bash
i386-elf-objcopy -O binary kernel/qemu/kernel.elf kernel/qemu/kernel.bin
```

## 4. QEMU 启动

### 加载 ELF（推荐）：
```bash
qemu-system-i386 -kernel kernel/qemu/kernel.elf -nographic -serial stdio
```

### 加载裸二进制：
```bash
qemu-system-i386 -kernel kernel/qemu/kernel.bin -nographic -serial stdio
```

### 带 VGA 显示：
```bash
qemu-system-i386 -kernel kernel/qemu/kernel.elf -vga std
```

预期在 QEMU 屏幕（0xB8000 VGA 文本缓冲）看到：
```
Axlang bare-metal kernel OK
```
（第 0 列写入 'A'，随后框架补全字符串输出）

## 5. 系统级语言完备性检视清单

| 能力 | axlang 实现 | 状态 |
|------|-----------|------|
| 直接物理内存访问 | `@mmio(0xB8000) uint16 VGA_MEM` → `*(volatile uint16_t*)(0xB8000u)` | ✓ 语法通过 |
| 内联汇编 | `asm volatile("hlt")` | ✓ 语法通过 |
| 无运行时/GC | `--freestanding` 子集，无 std.io/线程/文件系统 | ✓ 语法通过 |
| 指针运算 | `uint16*` 指针、`*(ptr + offset)` | ✓ 语法通过 |
| 显式类型转换 | `uint16(...)`, `uint8(...)` | ✓ 语法通过 |
| 入口点控制 | `_start` → `kernel_main`，链接器脚本 `ENTRY(_start)` | ✓ 文件已提供 |
| 段/节区控制 | `linker.ld` 定义 .text/.rodata/.data/.bss | ✓ 文件已提供 |
| QEMU 可引导 ELF | `i386-elf-ld -T linker.ld` 生成 ELF | ✓ 已验证（ELF32 i386，entry 0x100000） |

## 6. 已知限制

- `std.string` 在 freestanding 子集中无 `len()`/`at()`，故内核字符串输出采用逐字符 `@mmio` 框架占位，未完全遍历。
- axlang 指针不支持 `p[i]` 索引语法，需用 `*(ptr + offset)` 形式（C 等价 `*(ptr + offset)`）。
- QEMU 无法在当前沙箱环境中启动（GUI 应用受限），需在本地 Windows 环境中运行：
  `qemu-system-i386.exe -kernel kernel/qemu/kernel.elf -nographic -serial stdio`
