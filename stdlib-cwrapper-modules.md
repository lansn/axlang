# axlang 标准库：无法纯 ax 重写的模块记录

> 记录哪些标准库模块无法用纯 ax 语法实现（即必须保留 `c_wrapper`，使用 `extern "C"` + `unsafe` 调用 axrt C 原语），以及原因。
>
> 分类依据：`stdlib-plan.json` 中的 `impl` 字段。`pure_ax` = 纯 ax 语法，无 `extern "C"`，无 `unsafe`；`c_wrapper` = ax 层 `extern "C"` + 薄包装，真实逻辑在 C 层（axrt）。

---

## 1. 纯 ax 模块（已实现，共 18 个）

以下模块已用纯 ax 语法重写，无 `extern "C"`，无 `unsafe`，无需修改编译器 Rust 源码：

| 模块 | 源文件 | 说明 |
|------|--------|------|
| std.hash | `axc/std/hash.ax` | Adler-32/CRC-32/CRC-64/FNV-1a 校验和 |
| std.errors | `axc/std/errors.ax` | 错误类型定义（newError/errorIs/errorAs） |
| std.unicode.utf8 | `axc/std/unicode/utf8.ax` | UTF-8 编解码和 ASCII 字符分类 |
| std.unicode.utf16 | `axc/std/unicode/utf16.ax` | UTF-16 编码/解码 |
| std.strconv | `axc/std/strconv.ax` | 字符串与数值转换（formatFloat 保留 extern C 调用 ax_str_of_f64） |
| std.bytes | `axc/std/bytes.ax` | 字节数组操作 |
| std.csv | `axc/std/csv.ax` | CSV 读写 |
| std.math.big | `axc/std/math/big.ax` | 任意精度算术 |
| os.exec | `axc/std/os/exec.ax` | 外部命令执行（当前为 stub） |
| os.user | `axc/std/os/user.ax` | 用户信息查询（当前为 stub） |
| std.path | `axc/std/path.ax` | 路径操作（斜杠分隔） |
| std.iter | `axc/std/iter.ax` | 迭代器定义与操作 |
| std.slices | `axc/std/slices.ax` | 数组/切片操作 |
| std.net.http | `axc/std/net/http.ax` | HTTP 客户端（基于 std.net.socket） |
| std.encoding.base32 | `axc/std/encoding/base32.ax` | Base32 编解码 |
| std.encoding.base64 | `axc/std/base64.ax` | Base64 编解码（源文件在 std/ 根而非 encoding/ 子目录） |
| std.encoding.hex | `axc/std/hex.ax` | 十六进制编解码（源文件在 std/ 根而非 encoding/ 子目录） |
| std.encoding.xml | `axc/std/encoding/xml.ax` | XML 解析与生成（当前为 stub） |

---

## 2. 无法纯 ax 重写的模块（c_wrapper，共 30 个）

以下模块需要 C 原语（axrt 层提供），无法用纯 ax 实现，按无法重写的原因分类：

### 2.1 需 OS 文件 I/O 原语（文件打开/读写/删除/目录操作/stat）

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.io | `axc/std/io.ax` | 标准输入输出、文件读取需底层文件句柄操作 | ax_read_line / ax_read_file / ax_write_stdout |
| std.file | `axc/std/file.ax` | 文件打开/创建/读写/删除、目录操作、stat/chmod/utime | fopen/fclose/fread/fwrite/remove/rename/mkdir/stat/chmod/utime |
| std.bufio | `axc/std/bufio.ax` | 带缓冲文件读写，依赖 std.file 的 C 原语 | ax_file_buf_reader/writer/scanner |

### 2.2 需 OS 进程/环境/用户原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.os | `axc/std/os.ax` | 环境变量、进程、用户、主机名、信号等 OS 原语 | getenv/setenv/unsetenv/exit/getcwd/chdir/getpid/getppid/gethostname/setenv/unsetenv/getuid/getgid/geteuid/getegid/getgroups/executable/args/environ |
| std.env | `axc/std/env.ax` | 环境变量展开/清除/存在性判断/全部枚举，依赖 axrt C 原语 | ax_env_expand / ax_env_clearenv / ax_env_exists / ax_env_all |

### 2.3 需 libc 数学库原语（三角对数/指数/对数等）

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.math | `axc/std/math.ax` | sin/cos/tan/exp/log 等三角对数函数需 libc math.h | sin/cos/tan/exp/log/sqrt/pow/ceil/floor/round/sin/cos/tan/asin/acos/atan/atan2/hypot/cbrt/trunc/frexp/sinh/cosh/tanh/isNaN/isInf/signbit/copysign/dim/ldexp 等 |

注：std.math 中 abs/max/min/sign 等简单函数可后续拆分为纯 ax，但模块整体保持 c_wrapper。

### 2.4 需日志/输出原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.log | `axc/std/log.ax` | stderr 输出、exit(1)、abort()、文件重定向（setOutput） | stderr 输出 / exit / abort / 文件重定向 |

### 2.5 需信号处理原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.signal | `axc/std/signal.ax` | libc signal.h（signal/ignore/reset/raise/kill/sigprocmask），Windows 下为存根 | signal/ignore/reset/raise/kill/sigprocmask |

### 2.6 需正则表达式原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.regexp | `axc/std/regexp.ax` | libc regex.h（regcomp/regexec/regfree），Windows 下为存根 | regcomp/regexec/regfree |

### 2.7 需压缩/归档库原语（zlib/bzip2/DEFLATE/ZIP/TAR）

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.compress.gzip | `axc/std/compress/gzip.ax` | zlib 压缩/解压（RFC 1952） | zlib compress/decompress |
| std.compress.zlib | `axc/std/compress/zlib.ax` | zlib 压缩/解压（RFC 1950） | zlib compress/decompress |
| std.compress.bzip2 | `axc/std/compress/bzip2.ax` | bzip2 压缩/解压 | bzip2 compress/decompress |
| std.compress.flate | `axc/std/compress/flate.ax` | DEFLATE 压缩/解压（RFC 1951） | DEFLATE compress/decompress |
| std.compress.zip | `axc/std/compress/zip.ax` | ZIP 归档读写 | go:archive/zip 对应的 C 实现 |
| std.compress.tar | `axc/std/compress/tar.ax` | TAR 归档读写 | go:archive/tar 对应的 C 实现 |

### 2.8 需加密/安全原语（OpenSSL/MD5/SHA）

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.crypto.aes | `axc/std/crypto/aes.ax` | OpenSSL AES 加密/解密（FIPS 197） | OpenSSL AES |
| std.crypto.hmac | `axc/std/crypto/hmac.ax` | OpenSSL HMAC 消息认证码（FIPS 198-1） | OpenSSL HMAC |
| std.crypto.md5 | `axc/std/crypto/md5.ax` | MD5 哈希算法（RFC 1321） | MD5 |
| std.crypto.sha1 | `axc/std/crypto/sha1.ax` | SHA-1 哈希算法（RFC 3174） | SHA-1 |
| std.crypto.sha256 | `axc/std/crypto/sha256.ax` | SHA-256 哈希算法（FIPS 180-4） | SHA-256 |
| std.crypto.sha512 | `axc/std/crypto/sha512.ax` | SHA-512 哈希算法（FIPS 180-4） | SHA-512 |
| std.crypto.rand | `axc/std/crypto/rand.ax` | 加密安全随机数（OS/C crypto RNG） | OS crypto RNG |

### 2.9 需线程同步原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.sync | `axc/std/sync.ax` | 互斥锁/读写锁/等待组/Once 等线程同步原语 | 互斥锁/读写锁/等待组/Once |

### 2.10 需时间原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.time | `axc/std/time.ax` | 时间戳/休眠/日期格式化（time/usleep 等） | time/usleep/日期格式化 |

### 2.11 需随机数原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.rand | `axc/std/rand.ax` | rand/srand 随机数生成 | rand/srand |

### 2.12 需字符串 C 函数原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.string | `axc/std/string.ax` | 编译器内建模块（INTERNAL_BUILTIN），需 C 字符串函数（strcmp/strstr/strlen 等） | strcmp/strstr/strlen/isspace/toupper/tolower/isdigit/isalpha/isspace/islower/isupper/isalnum 等 |

### 2.13 需本地化原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.locale | `axc/std/locale.ax` | libc locale.h（setlocale/localeconv） | setlocale/localeconv |

### 2.14 需 object 运行时分发原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.json | `axc/std/json.ax` | object 类型运行时分发（ax_json_stringify/marshal_indent/valid/parse_result） | ax_json_stringify / marshal_indent / valid / parse_result |
| std.math.cmp | `axc/std/math/cmp.ax` | object 类型运行时分发（ax_std_math_cmp_compare/less） | ax_std_math_cmp_compare / ax_std_math_cmp_less |

### 2.15 需 Socket 原语

| 模块 | 源文件 | 无法纯 ax 的原因 | C 原语依赖 |
|------|--------|-----------------|-----------|
| std.net.socket | `axc/std/net/socket.ax` | TCP Socket 连接/发送/接收/关闭，需 Winsock2（Windows）或 POSIX Socket（Unix） | ax_net_socket_connect/send/recv/close |

---

## 3. 不在 stdlib-plan.json 中但实际存在的模块

以下模块有源码文件，但 `stdlib-plan.json` 中未登记，建议补充：

| 模块 | 源文件 | impl 类型 | 建议 |
|------|--------|-----------|------|
| std.net.socket | `axc/std/net/socket.ax` | c_wrapper | 补充到 plan，impl=c_wrapper，需 Socket C 原语 |
| std.flag | `axc/std/flag.ax` | pure_ax | 补充到 plan，impl=pure_ax |
| std.env | `axc/std/env.ax` | c_wrapper | 补充到 plan，impl=c_wrapper，需 env C 原语 |

---

## 4. stdlib-plan.json 已知问题

1. **重复条目**：`std.csv` 出现两次（行 2059 和 3108），内容相同。
2. **源文件路径不一致**：`std.encoding.base64` 的 `sourceFile` 写为 `axc/std/encoding/base64.ax`，实际文件在 `axc/std/base64.ax`；`std.encoding.hex` 同上，实际文件在 `axc/std/hex.ax`。
3. **缺失模块**：`std.net.socket`、`std.flag`、`std.env` 未在 plan 中登记。

---

## 5. 后续解决建议

- **短期**：将上述第 3 节的 3 个模块补充到 `stdlib-plan.json`；修正第 4 节的重复条目和路径问题。
- **中期**：对于 c_wrapper 模块中的简单函数（如 std.math 的 abs/max/min/sign、std.string 的 isDigit/isAlpha 等），可评估是否可拆分为纯 ax 实现，降低对 C 原语的依赖。
- **长期**：若 axlang 后续引入内建 FFI 或系统调用能力，部分 c_wrapper 模块可重新评估为 pure_ax。
