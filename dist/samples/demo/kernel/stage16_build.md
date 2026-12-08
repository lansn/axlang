# 第 16 阶段：Shell 命令行解释器 — 构建与集成说明

## 1. 概述

本阶段新增 `kernel/stage16_shell.ax`，实现用户态 Shell，提供内置命令 `cd` / `ls` / `cat` / `pwd` / `echo` / `help` / `exit`，并预留外部 ELF 程序执行接口。全部通过系统调用（`sys_read`/`sys_write`/`sys_open`/`sys_close`/`sys_exit`）与 VFS/文件系统交互，构成人机交互闭环。

本阶段为**代码框架，未实际编译运行**。axlang 指针/字节操作语法为框架占位，需按实际编译器语法微调（参考 `tests/run/*.ax` 的语法风格）。

## 2. 前置依赖（阶段 1~15）

| 阶段 | 文件 | 职责 |
|------|------|------|
| 1 | `boot.s` / `kernel.ax` | 引导入口、内核入口 |
| 2 | `idt.ax` / `clock.ax` | IDT、时钟中断 ISR |
| 3 | `pmm.ax` | 位图页分配器 `alloc_page`/`free_page` |
| 4 | `paging.ax` / `pagefault.ax` | 页表、CR3 切换、缺页中断 0x0E |
| 5 | `process.ax` / `scheduler.ax` / `syscall.ax` | PCB、轮转调度、INT 0x80 系统调用 |
| 6 | `elf.ax` / `usermem.ax` / `copyin.ax` / `userret.ax` | ELF 加载、用户页目录、拷贝入内、IRET 回 Ring 3 |
| 8 | `ramfs.ax` | 可写内存文件系统 |
| 9 | `disk.ax` / `fat.ax` | ATA PIO 磁盘驱动、FAT12/16 簇链 |
| 10 | `buf_cache.ax` | 块缓存 Clock/LRU 替换 |
| 11 | `vfs.ax` | 多 fd 上下文 VFS(`open`/`read`/`write`/`create`/`unlink`/`mkdir`) |
| 12 | `fat.ax` | 子目录递归遍历、`.`/`..` 创建 |

## 3. 代码结构 (`kernel/stage16_shell.ax`)

- `str_len` / `str_cmp` / `str_copy`：裸机基础字符串辅助（框架占位，待 `std.string` 替换）
- `parse_cmd`：空白分隔命令行拆分，返回 `argc`
- `shell_cd` / `shell_ls` / `shell_cat` / `shell_pwd` / `shell_echo` / `shell_help`：内置命令（框架占位，`print "not implemented"`）
- `shell_exec_external`：外部 ELF 程序执行入口（依赖阶段 6~11，框架占位）
- `shell_main`：Shell 主循环（提示符 → 读取 → 拆分 → 分派）
- `main`：入口，由内核启动第一个用户态进程调用，或作为内核内建 shell 运行

## 4. 系统调用约定（需与 `syscall.ax` 一致）

```c
// 示例，需按实际 syscall.ax 调整
const SYS_READ  = 3;
const SYS_WRITE = 4;
const SYS_OPEN  = 5;
const SYS_CLOSE = 6;
const SYS_EXIT  = 1;

int sys_read(int fd, *mut u8 buf, int len);
int sys_write(int fd, *const u8 buf, int len);
int sys_open(*const u8 path, int flags);
int sys_close(int fd);
void sys_exit(int code);
```

## 5. 后续补全项（框架占位 → 可编译）

1. **UART/PS2 键盘驱动**：`sys_read(FD_STDIN, ...)` 当前无实际输入源，需前置实现串口或键盘中断驱动。
2. **VFS chdir/readdir**：`shell_cd` / `shell_ls` 依赖 VFS 目录操作，尚未接线。
3. **外部程序加载**：`shell_exec_external` 需串联 `elf.ax` 解析、`usermem.ax` 映射、`copyin.ax` 加载、`process.ax` 创建 PCB、`scheduler.ax` 入队、`userret.ax` IRET 回 Ring 3。
4. **字符串字面量 → 指针转换**：代码中 `path = "."` 等处为占位语法，需按 axlang 实际指针语法调整。
5. **if/while 无圆括号**：已遵循 `E2016` 约定（`if cond { ... }`），其余指针运算语法仍需按编译器实际能力微调。

## 6. 构建命令（参考，未实际验证）

```bash
# 在 axlang 工具链下，将 stage16_shell.ax 与内核其他阶段一起编译链接
# 示例（具体标志需按 build.sh / build.cmd 调整）：
./dist/axc.exe kernel/stage16_shell.ax --target=i386 --nostdlib -T kernel/linker.ld -o kernel/shell.bin
# 或与 kernel.ax 一起链接为内核镜像
```

## 7. 铁律提醒

- C 代码必须标准 C11，禁 GNU/Clang 扩展。
- Git：严禁 `git add -A`，按文件名逐个 `add`；双推 `git push github main` + `git push origin main:master`。
- `.workbuddy/` 不入库。
