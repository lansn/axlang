# OpenSSL + zlib 安装与 axc 集成 SOP

**项目**：axlang (axc 编译器 v0.0.31)  
**适用环境**：Windows + Git Bash + portable mingw64 (`D:/Portable/mingw64/`)  
**文档版本**：1.0  
**更新日期**：2026-12-07  

---

## 1. 目的

axc 标准库中的 `std.crypto.aes`、`std.crypto.hmac`、`std.compress.gzip`、`std.compress.zlib`、`std.compress.flate` 依赖 OpenSSL 和 zlib 开发库。  
本 SOP 指导在 Windows 上安装这两个开发库，并让 axc 探测到并启用真实加密/压缩实现（替代当前的 stub 桩代码）。

---

## 2. 核心设计原则（已在代码中实现）

| 原则 | 说明 |
|------|------|
| 编译时探测 | `axc librtcompile` 时用目标平台 gcc 编译含 `<openssl/evp.h>` / `<zlib.h>` 的测试程序，成功即探测通过 |
| 按平台缓存 | 运行时 `.o` 缓存按 `dist/obj/<platform>/rtc/` 隔离，不同平台互不干扰 |
| 优雅降级 | 未安装开发库时，`#ifdef HAVE_OPENSSL` / `#ifdef HAVE_ZLIB_H` 守卫的 C 代码退化为 stub（返回空/-1），编译链接不报错 |
| 链接时按需加库 | 仅探测成功时才在链接命令中加 `-lcrypto` / `-lz` |

---

## 3. 前置检查

执行以下命令，确认当前 axc 可用：

```bash
# 在 D:/Project/axlang 目录下
dist/axc.exe --version
dist/axc.exe doctor
```

预期输出：
- `axc 0.0.31 (axlang compiler)`
- `自检通过（6 项）`

确认当前未安装 OpenSSL/zlib（探测应返回 false）：

```bash
ls D:/Portable/mingw64/include/openssl/evp.h   # 应不存在
ls D:/Portable/mingw64/include/zlib.h           # 应不存在
ls D:/Portable/mingw64/lib/libcrypto.a          # 应不存在
ls D:/Portable/mingw64/lib/libz.a               # 应不存在
```

---

## 4. 步骤 1：下载 MSYS2

访问 [https://www.msys2.org/](https://www.msys2.org/)，下载最新的 Windows x86_64 安装器（如 `msys2-x86_64-latest.exe`）。

---

## 5. 步骤 2：安装 MSYS2

1. 双击运行安装器。
2. 安装路径建议：`C:\msys64`（**不要**安装在带中文或空格的路径）。
3. 安装完成后，会弹出 MSYS2 终端。**先不要关闭**。

---

## 6. 步骤 3：更新包数据库与基础包

在 MSYS2 终端中执行：

```bash
pacman -Sy
```

如果提示需要更新 `pacman` 本身，按提示执行：

```bash
pacman -S --needed pacman-mirrors
pacman -Syu
```

> 注意：`pacman -Syu` 如果提示某些包被锁定或需要关闭当前终端再运行，按提示关闭当前 MSYS2 窗口，从开始菜单重新打开“MSYS2 MSYS”，再执行一次 `pacman -Syu`，直到无更新提示。

---

## 7. 步骤 4：安装 OpenSSL 和 zlib 开发包

在 MSYS2 终端中执行：

```bash
pacman -S mingw-w64-x86_64-openssl mingw-w64-x86_64-zlib
```

安装完成后，默认文件路径为：

| 文件 | MSYS2 默认路径 |
|------|---------------|
| OpenSSL 头文件 | `C:\msys64\mingw64\include\openssl\evp.h` |
| OpenSSL 库 | `C:\msys64\mingw64\lib\libcrypto.a` |
| OpenSSL 库（可选） | `C:\msys64\mingw64\lib\libssl.a` |
| zlib 头文件 | `C:\msys64\mingw64\include\zlib.h` |
| zlib 头文件（依赖） | `C:\msys64\mingw64\include\zconf.h` |
| zlib 库 | `C:\msys64\mingw64\lib\libz.a` |

---

## 8. 步骤 5：拷贝头文件和库到 portable mingw64

axc 调用的 gcc 是 `D:/Portable/mingw64/bin/gcc.exe`，探测程序也用该 gcc 编译，因此需要把头文件和 `.a` 库拷贝到对应位置。

在 Windows 命令行（cmd 或 PowerShell）或 Git Bash 中执行：

### 方案 A：Git Bash（推荐）

```bash
# OpenSSL 头文件
cp -r C:/msys64/mingw64/include/openssl D:/Portable/mingw64/include/

# OpenSSL 库
cp C:/msys64/mingw64/lib/libcrypto.a D:/Portable/mingw64/lib/
cp C:/msys64/mingw64/lib/libssl.a D:/Portable/mingw64/lib/

# zlib 头文件
cp C:/msys64/mingw64/include/zlib.h D:/Portable/mingw64/include/
cp C:/msys64/mingw64/include/zconf.h D:/Portable/mingw64/include/

# zlib 库
cp C:/msys64/mingw64/lib/libz.a D:/Portable/mingw64/lib/
```

### 方案 B：PowerShell

```powershell
# OpenSSL 头文件
Copy-Item -Recurse "C:\msys64\mingw64\include\openssl" "D:\Portable\mingw64\include\"

# OpenSSL 库
Copy-Item "C:\msys64\mingw64\lib\libcrypto.a" "D:\Portable\mingw64\lib\"
Copy-Item "C:\msys64\mingw64\lib\libssl.a" "D:\Portable\mingw64\lib\"

# zlib 头文件
Copy-Item "C:\msys64\mingw64\include\zlib.h" "D:\Portable\mingw64\include\"
Copy-Item "C:\msys64\mingw64\include\zconf.h" "D:\Portable\mingw64\include\"

# zlib 库
Copy-Item "C:\msys64\mingw64\lib\libz.a" "D:\Portable\mingw64\lib\"
```

---

## 9. 步骤 6：验证文件到位

在 Git Bash 中执行：

```bash
ls -la D:/Portable/mingw64/include/openssl/evp.h
ls -la D:/Portable/mingw64/lib/libcrypto.a
ls -la D:/Portable/mingw64/include/zlib.h
ls -la D:/Portable/mingw64/lib/libz.a
```

四个文件都应存在且非空。如果缺少 `zconf.h`，zlib.h 编译会失败，需一并拷贝。

---

## 10. 步骤 7：重新预编译 axc 运行时

在 `D:/Project/axlang` 目录下执行：

```bash
dist/axc.exe librtcompile
```

预期输出（安装成功后）：

```
axc: OpenSSL 开发库可用，对 aes/hmac 启用真实加密实现
axc: zlib 开发库可用，对 gzip/zlib/flate 启用真实压缩实现
axc: 预编译 axrt 运行时 N 个成功，0 个失败 -> dist/obj/win/rtc
axc: 运行时预编译完成，成功 N 个 .o，失败 0 个，后续 axc run/build 将复用缓存
```

如果仍显示“不可用（走 stub）”，说明头文件或库路径不对，返回步骤 8 检查。

---

## 11. 步骤 8：验证功能测试

### 11.1 编译 crypto 测试

```bash
dist/axc.exe build tests/run/crypto_test.ax -o /tmp/crypto_test.exe
```

### 11.2 运行 crypto 测试

```bash
# Git Bash
/tmp/crypto_test.exe

# 或 PowerShell
C:\Users\lansn-lan\AppData\Local\Temp\crypto_test.exe
```

安装 OpenSSL 前：输出 `aesEncryptLen= 0`、`hmacSumLen= 0`（stub 返回空数组）  
安装 OpenSSL后：输出非零长度（真实加密/摘要结果）

### 11.3 编译 gzip 测试

```bash
dist/axc.exe build tests/run/gzip_file_test.ax -o /tmp/gzip_test.exe
```

### 11.4 运行 gzip 测试

```bash
/tmp/gzip_test.exe
```

预期输出（源文件不存在，均返回 -1，这是正常边界行为）：

```
gzip.compressFile(noexist)= -1
gzip.compressFile end
gzip.decompressFile(noexist)= -1
gzip.decompressFile end
ok
```

---

## 12. 跨平台 / 交叉编译补充说明

axc 支持多目标平台，OpenSSL/zlib 需按平台分别安装：

| 平台 | 缓存目录 | 安装方式 | 探测 gcc |
|------|---------|---------|---------|
| Windows host | `dist/obj/win/rtc/` | MSYS2 pacman → 拷贝到 `D:/Portable/mingw64/` | `D:/Portable/mingw64/bin/gcc.exe` |
| Linux host | `dist/obj/linux/rtc/` | `apt install libssl-dev zlib1g-dev` | 系统 gcc |
| ARM 交叉 | `dist/obj/arm/rtc/` | 交叉工具链 sysroot 中安装 | `arm-none-eabi-gcc` |
| RISC-V 交叉 | `dist/obj/riscv/rtc/` | 交叉工具链 sysroot 中安装 | `riscv64-unknown-elf-gcc` |
| AArch64 交叉 | `dist/obj/aarch64/rtc/` | 交叉工具链 sysroot 中安装 | `aarch64-none-elf-gcc` |
| 龙芯交叉 | `dist/obj/loongarch/rtc/` | 交叉工具链 sysroot 中安装 | `loongarch64-linux-gnu-gcc` |

交叉编译时运行：

```bash
dist/axc.exe librtcompile --target=arm
dist/axc.exe librtcompile --target=riscv
```

axc 会自动用对应交叉 gcc 进行探测，并把 `.o` 缓存到对应平台目录，互不干扰。

**裸机目标**（baremetal）不编译 crypto/compress 模块（不在 `BAREMETAL_RTC_ALLOW` 白名单内），无需安装 OpenSSL/zlib。

---

## 13. 路径对照表

| 项 | 路径 |
|----|------|
| axc 编译器 | `D:/Project/axlang/dist/axc.exe` |
| 运行时 C 源码 | `D:/Project/axlang/axc/rtc/` |
| 标准库生成 C 源码 | `D:/Project/axlang/dist/axc/lib/gen/` |
| 运行时 .o 缓存（Windows host） | `D:/Project/axlang/dist/obj/win/rtc/` |
| 标准库 .o 缓存（Windows host） | `D:/Project/axlang/dist/obj/win/lib/` |
| mingw64 头文件目录 | `D:/Portable/mingw64/include/` |
| mingw64 库文件目录 | `D:/Portable/mingw64/lib/` |
| MSYS2 默认安装路径 | `C:\msys64\mingw64\` |
| 测试用例（crypto） | `D:/Project/axlang/tests/run/crypto_test.ax` |
| 测试用例（gzip） | `D:/Project/axlang/tests/run/gzip_file_test.ax` |

---

## 14. 故障排除

| 现象 | 可能原因 | 解决办法 |
|------|---------|---------|
| `librtcompile` 仍显示 OpenSSL 不可用 | 头文件未拷贝到 `D:/Portable/mingw64/include/openssl/` | 重新执行步骤 8 的 `cp` 命令 |
| `librtcompile` 仍显示 zlib 不可用 | 缺少 `zconf.h` 或 `libz.a` | 确保 `zlib.h`、`zconf.h`、`libz.a` 都已拷贝 |
| 链接时报找不到 `-lcrypto` | `libcrypto.a` 不在库搜索路径 | 确认文件在 `D:/Portable/mingw64/lib/`，或用 `-L` 显式指定 |
| `crypto_test.exe` 运行崩溃 (0xC0000005) | OpenSSL 未安装，stub 返回空数组，清理时 `ax_free(NULL)` | 安装 OpenSSL 后重新 `librtcompile`，或忽略（stub 预期行为） |
| 交叉平台探测失败 | 交叉工具链 sysroot 缺少头文件/库 | 在交叉工具链的 `include/` 和 `lib/` 中安装对应平台的 OpenSSL/zlib |

---

## 15. 完成标志

执行以下命令，全部通过即为完成：

1. `dist/axc.exe doctor` → `自检通过（6 项）`
2. `dist/axc.exe librtcompile` → 显示 OpenSSL 和 zlib 均“可用”
3. `dist/axc.exe build tests/run/crypto_test.ax` → 退出码 0
4. `dist/axc.exe build tests/run/gzip_file_test.ax` → 退出码 0

---

> **注意**：本 SOP 仅针对 Windows + portable mingw64 环境。Linux 或其他平台请参考第 12 节的跨平台说明，按各平台包管理器安装对应开发包即可，axc 探测逻辑无需修改。
