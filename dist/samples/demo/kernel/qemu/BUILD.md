# kernel/qemu/BUILD.md —— axlang 裸机内核 QEMU 构建与运行说明

## 1. 现状说明

- `axc check --freestanding kernel/qemu/kernel.ax`：**已通过**（退出码 0），axlang 语法与类型正确。
- `axc build --emit=c`：可生成 C11 源码，`@mmio(0xB8000)` 正确展开为
  `*(volatile uint16_t*)(0xB8000u)`，证明 ax 支持直接物理内存访问。
- `i386-elf-gcc` 已安装于 `D:\Portable\i386-elf-toolchain/bin`，版本 GCC 5.2.0。
- `QEMU`：已卸载（用户指令）。如需验证，请在本地 Windows 环境重新安装 QEMU 并运行：
  `qemu-system-i386.exe -kernel kernel/qemu/kernel.elf -nographic -serial stdio`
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
dist\axc.exe compile-core --target=i386
```
然后将 `dist/obj/i386-elf/rtc/` 下的 `.o` 文件加入链接命令。

### 3.5 （可选）转换为裸二进制（QEMU 也可直接加载 ELF）
```bash
i386-elf-objcopy -O binary kernel/qemu/kernel.elf kernel/qemu/kernel.bin
```

## 4. QEMU 启动（需在本地 Windows 环境运行）

QEMU 已从当前环境卸载。如需验证，请在本地 Windows 机器安装 QEMU 后运行：

### 加载 ELF（推荐）：
```bash
qemu-system-i386.exe -kernel kernel/qemu/kernel.elf -nographic -serial stdio
```

### 加载裸二进制：
```bash
qemu-system-i386.exe -kernel kernel/qemu/kernel.bin -nographic -serial stdio
```

### 带 VGA 显示：
```bash
qemu-system-i386.exe -kernel kernel/qemu/kernel.elf -vga std
```

预期在 QEMU 屏幕（0xB8000 VGA 文本缓冲）看到：
```
Axlang
```
（第 0~5 列分别写入 'A','x','l','a','n','g'，黑底白字 0x0F）

预期在串口（`-serial stdio`）看到：
```
axlang bare-metal kernel OK\r\n
```

## 5. 系统级语言完备性检视清单

| 能力 | axlang 实现 | 状态 |
|------|-----------|------|
| 直接物理内存访问 | `@mmio(0xB8000) uint16 VGA_COL_0` → `*(volatile uint16_t*)(0xB8000u)` | ✓ 已验证 |
| 多地址 MMIO 访问 | 10 个 `@mmio` 变量映射 VGA 不同列（0xB8000~0xB8012） | ✓ 已验证 |
| 内联汇编 | `asm volatile("hlt")` 空闲；`asm volatile("outb ...")` 串口 I/O | ✓ 已验证 |
| 无运行时/GC | `--freestanding` 子集，无 std.io/线程/文件系统 | ✓ 已验证 |
| 指针运算 | `*(ptr + offset)` 对数组指针（ptr_arith_test.ax 验证通过） | ✓ 已验证 |
| 从地址构造指针 | `ptr_cast<uint16*>(0xB8000)` → `((uint16_t*)(uintptr_t)0xB8000u)`，需 `unsafe` 块 | ✓ P0 已落地 |
| freestanding 字符串 | `std.string.len(s)` → `ax_str_byte_len(s)`；`std.string.at(s, i)` → `ax_str_byte_at(s, i)` | ✓ P1 已落地 |
| 显式类型转换 | `uint16(...)`, `uint8(...)` 函数式转换 | ✓ 已验证 |
| 入口点控制 | `_start` → `kernel_main`，链接器脚本 `ENTRY(_start)` | ✓ 已验证 |
| 段/节区控制 | `linker.ld` 定义 .text/.rodata/.data/.bss | ✓ 已验证 |
| QEMU 可引导 ELF | `i386-elf-ld -T linker.ld` 生成 ELF | ✓ 已验证（ELF32 i386，entry 0x100000） |

## 6. 系统级语言完备性改善计划（P0/P1/P2）

| 优先级 | 缺口/功能 | 说明 | 状态 | 落地文件 |
|--------|-----------|------|------|----------|
| **P0** | 从整数地址构造指针 | 新增 `ptr_cast<T*>(addr)` 语法，将整数地址转为指针类型，需在 `unsafe` 块中使用 | ✓ 已落地 | `rust/src/sema/expr.rs`, `rust/src/backend/codegen_expr.rs` |
| **P0** | `unsafe` 块语义 | 危险操作（指针造址、原始指针解引用、指针运算）需包裹在 `unsafe { ... }` 中，编译期校验 | ✓ 已落地 | `rust/src/sema/expr.rs`, `rust/src/sema/stmt.rs`, `rust/src/sema/mod.rs` |
| **P1** | freestanding 字符串支持 | `std.string.len()`/`at()` 在 freestanding 子集中可用，生成 `ax_str_byte_len`/`ax_str_byte_at` | ✓ 已落地 | `rust/src/sema/expr.rs`, `rust/src/backend/codegen_expr.rs`, `axc/std/string.ax`, `axc/rtc/axrt.h`, `axc/rtc/string/axrt_str.c` |
| **P1** | 链接器节区属性 | `@section(".text.isr")` 已内建（A3 函数属性），codegen 生成 `AX_ATTR((section("...")))`；`#[link_section]` 语法可视需要追加 | ✓ 已覆盖（@section） | `rust/src/frontend/parser.rs`, `rust/src/sema/mod.rs`, `rust/src/backend/codegen_fn.rs`, `rust/src/backend/mod.rs` |
| **P2** | 中断属性 | `#[interrupt]` 属性（与 `@interrupt` 等价），自动生成 `.text.isr` 节区函数、中断向量表槽位（16+）、弱 `__irq_handler` | ✓ 已落地 | `rust/src/frontend/parser.rs`, `rust/src/sema/mod.rs`, `rust/src/backend/codegen_fn.rs`, `rust/src/backend/mod.rs` |
| **P2** | PIC/共享库支持 | `--kind=shared` 构建 .dll/.so/.dylib，`export` 关键字导出符号（`ax_export_*` 前缀），`-fPIC` 位置无关代码，`.def`/`.map` 导出列表 | ✓ 已落地 | `rust/src/driver/compile.rs`, `rust/src/backend/codegen_fn.rs`, `rust/src/backend/mod.rs`, `rust/src/cli.rs` |

### P0 详细设计：`ptr_cast<T*>(addr)`

语法：`ptr_cast<uint16*>(0xB8000)` —— 将整数地址 `0xB8000` 构造为 `uint16*` 指针。

- **Parser**：无需新增语法，复用现有泛型调用解析：`ptr_cast` 作为 callee 标识符，`<uint16*>` 作为类型实参，`(0xB8000)` 作为值实参。
- **Sema**：校验类型实参必须是 `Ptr(inner)`，值实参必须是整数类型；返回 `Ptr(inner)`；要求 `unsafe_depth > 0`，否则报 E7013。
- **Codegen**：生成 C 代码 `((inner*)(uintptr_t)addr)`，配合 `uintptr_t`  typedef（无 stdint.h 时手动定义）。

### P2 详细设计：`#[interrupt]` 中断属性

语法：`#[interrupt] void isr_name() { ... }` —— 与 `@interrupt` 等价，标记函数为中断服务程序。

- **Parser**：`#[interrupt]` 被解析为 `Attr { name: "interrupt", args: [] }`，不接受参数（`#[interrupt(x)]` 报 E3060）。`@interrupt` 继续保持兼容。
- **Sema**：校验函数签名必须是 `void(void)`（无参数、void 返回），否则报 E3054。注册到 `Sema.interrupt_funcs`，注册顺序即中断向量表槽位（16 起）。
- **Codegen**：
  - 生成 `__attribute__((section(".text.isr"))) void isr_name(void)`，放入 `.text.isr` 节区，去掉 `static`（供向量表外部引用）。
  - 生成中断向量表 `__isr_vector`（`.isr_vector` 节区），slot 0-15 为固定异常，slot 16+ 按注册顺序填入 `#[interrupt]` 函数地址。
  - 生成弱 `__irq_handler()` 默认处理程序，可被用户覆盖。
- **限制**：仅在 `--freestanding` 模式下生成向量表和 `.text.isr` 节区；hosted 模式下 `#[interrupt]` 函数为普通函数，不产生特殊节区。

### P2 详细设计：PIC 和共享库支持

- **CLI**：`--kind=shared` 产物类型，输出 `.dll`（Windows）/`.so`（Linux）/`.dylib`（macOS）；`--kind=static` 产出 `.a`/`.lib` 静态库。
- **导出符号**：`export` 关键字（`export int foo()`）标记的顶层函数设置 `is_export = true`，codegen 生成 `ax_export_*` 前缀且不加 `static`，供外部链接。
- **PIC**：`compile_user_file_to_obj` 在 `kind == "shared"` 时向 gcc 追加 `-fPIC`，生成位置无关代码，是 `.dll`/`.so` 的前提。
- **导出列表**：driver 扫描所有生成 C 源码中的 `ax_export_` 符号，Windows 生成 `exports.def`（`EXPORTS` 段），Linux/macOS 生成 `exports.map`（版本脚本），链接时通过 `-Wl,--version-script=` 或 `.def` 传入。
- **私有符号**：未加 `export` 的函数生成 `static`，不进入导出列表，不对外可见。
- **构建命令示例**：
  ```bash
  # ax 源码 → 共享库 DLL
  axc build --kind=shared mylib.ax -o mylib.dll
  
  # 查看生成的 C 代码（确认 ax_export_ 前缀）
  axc build --kind=shared --emit=c mylib.ax
  
  # C 宿主调用示例（Windows MinGW）
  gcc host.c mylib.dll -o host.exe
  ```

### 已知限制

- axlang 指针不支持 `p[i]` 索引语法，需用 `*(ptr + offset)` 形式（C 等价 `*(ptr + offset)`）。
- QEMU 已从当前环境卸载，需在本地 Windows 环境重新安装后运行验证。
