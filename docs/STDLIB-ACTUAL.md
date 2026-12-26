# axlang 标准库参考（基于实际 ax 源码）

> **生成依据**：`axc/std/*.ax` 实际源码（v0.0.31），与编译器源码 `rust/src/sema/mod.rs` 的 `STDLIB_MODULES` 同步核对。
> **修订日期**：2026-12-25
> **本次更新**：新增 `std.encoding.pem` 模块条目（PEM 编解码，Block 类与 Encode/Decode）；模块总数 73→74。统一 `/** ... */` 文档注释与 C 风格显式类型，对外函数 14→29：新增时区/历法/格式化/解析函数 `dateLocal`（本地时区构造，自动夏令时）、`unixSeconds/unixMillis/unixMicros/unixNanos`、`parts/utcParts`（10 项 `int[]`：年月日时分秒毫秒/星期/年内天/时区偏移秒）、`formatTime/formatTimeUTC`（纯 ax 的 `strftime` 风格布局引擎，支持 `%Y %y %m %d %e %H %I %M %S %f %p %a %A %b %B %j %w %u %z %s %n %t %%` 及 `%F %T %R %D` 组合展开）、`toStringUTC`、`isoString`（RFC3339 毫秒 + 时区偏移）、`parseTime`（按布局解析为 Unix 毫秒，支持 `%z`/`%s`/12 小时制/月名星期名；返回 `result<time>`，失败以 `throw "..."` 自动包装为 `error.Invalid` 并携带具体原因）、`isLeapYear/daysInMonth`、`formatDuration`（Go 风格时长 `1h2m3.5s`）。配套重写 C 运行时 `axrt_time.c`：纯 C11 民用历换算（Howard Hinnant 算法，O(1)，任意年份与负时间戳），`ax_time_parts`/`ax_time_make` 支持本地与 UTC，修复 Windows MS CRT `gmtime/localtime/mktime` 不支持负 `time_t` 导致 1970 年前时间错误的问题（改用纯算术 UTC + `FileTimeToSystemTime`/`SystemTimeToTzSpecificLocalTime`/`TzSpecificLocalTimeToSystemTime`），`ax_time_format` 改为动态扩容缓冲避免长格式截断；`date()` 保持 UTC、`toString/formatTime/parts/isoString` 为本地时区（`file_time_full_test` 基线不变）。同步修复编译器后端跨模块函数 extern 前向声明的返回类型：原先取调用节点槽类型 `ty_or_int(e.id)`，在 `try` 块隐式 result 展开（`time t = std.time.parseTime(...)` 会把槽类型改写成解包后的 `time`）或期望类型改写槽类型时，`result<T>` 会退化为内层类型（`result<time>` 被声明成 `int64_t`，与模块内定义 `axres_*` 冲突报 gcc conflicting types）；现改为取函数声明返回类型 `funcs[f].ret`（并按 `@ref` 追加 `*`），标准库与用户模块的 `result<T>` 跨模块调用均可正确链接，`std.time.parseTime` 恢复 `result<time>` 返回并支持 `try/catch` 解包与后缀 `try` 传播。此前更新：`std.os` 重写——统一 `/** ... */` 文档注释与 C 风格显式类型，对外统一返回 `int`（C 桥接层 `int32` 显式转换），新增 `userConfigDir`（对标 Go `os.UserConfigDir`）/`exeDir`（可执行文件所在目录）/`envOr`（带默认值读环境变量）三个函数（函数数 21→24）；配套修正运行时 `axrt_os.c` 在 Windows 下的 UTF-8 一致性——`getwd/chdir/hostname/executable/tempDir/userCacheDir/userConfigDir/setenv/unsetenv/environ/getenv` 全部改走宽字符 API 再转 UTF-8（中文路径与中文环境变量不再乱码），Windows `getppid` 由固定返回 0 改为 `CreateToolhelp32Snapshot` 进程快照真实查询，`setenv/unsetenv` 同时同步 Win32 环境块与 CRT 环境块，`std.env.clearenv` 同步清理宽字符环境块。`std.net.url` 重写——纯 ax 实现百分号编解码/URL 拆解组装/相对引用解析/查询串工具：`parseUrl` 复用 `splitUrl`（剥离 userinfo/查询串/片段、支持 IPv6 方括号、按 scheme 推断默认端口），`urlEncode` 改按 UTF-8 字节编码并消除循环内字符串拼接 O(n²)，新增 `splitUrl/buildUrl/resolveUrl/urlDecode/queryEscape/queryUnescape/pathEscape/pathUnescape/parseQuery/queryGet/encodeQuery`（2→13 个函数）。此前更新：`std.regexp` 重写——由旧版 C `regex.h` 包装（Windows 全存根）改为纯 ax 正则引擎：递归下降解析模式 → 扁平 AST（`int[]` 节点表）→ Thompson NFA 字节码（`CHAR/ANY/CLASS/SPLIT/JMP/BOL/EOL/MATCH`）→ 有序 Pike VM（leftmost-first，线性时间 O(n·m)，无回溯爆炸），模式与主题均按 Unicode 码点处理，`.` 匹配单个码点、返回码点索引；支持 `[]`/`[^]` 字符类（区间、`\d\D\w\W\s\S`、转义）、`|`、`(...)`、`(?:...)`、内联/作用域标志 `(?i)(?m)(?s)(?i:...)(?-i)`、量词 `* + ? {n} {n,} {n,m}` 及惰性后缀 `?`、转义 `\n\r\t\f\v\a\xHH\uHHHH`；函数数 7→16，补全 `isValid/fullMatch/matches/findString/findAllIndex/findAll/replaceFirst/splitN/quoteMeta`，`replace/replaceFirst` 改为字面量替换，`split/splitN` 对齐 Go `regexp.Split` 语义（空主题/空匹配边界一致），`free` 保留为兼容空操作 `regexp_free`（句柄为纯 ax `int[]`，随作用域自动释放）。C 层仅新增 3 个线性 UTF-8 原语 `ax_regexp_utf8_codepoints/ax_regexp_utf8_offsets/ax_regexp_slice_bytes`（纯标准 C11），消除逐码点访问的 O(n²)。此前更新：`std.encoding.xml` 重写——补全文本级 XML 工具 `escape/escapeText/unescape/valid/cdata/wrap/parseAttrs/stripTags`（函数数 2→15，纯 ax 线性实现），对象级保留 C 原语桥接；同步修复运行时 `ax_str_data` 在 -O0 未内联时返回已失效形参副本栈地址的问题（改为取实参地址的 C11 宏 `ax_str_data_ptr(&(s))`，修复 `containsAny`/`indexAny`/`lastIndexAny` 多字符集误判，纯标准 C11）。此前更新：`std.sort` 重写为 O(n log n) 原地堆排序并补全 `float64sAreSorted`/`searchFloat64s`（新增 2.57 节）；`std.bufio` 重写并补全 `readAll`/`readLines`/`writeLines`；`std.csv` 重写为引号感知解析与按需转义写出（支持引号内逗号/换行/`""`/CRLF），补全 `parseLine`/`parseAll`/`formatLine`/`writeAll`；`std.slices` 重写——统一 `/** ... */` 文档注释与 C 风格显式类型，新建数组先 resize 到目标长度再一次直写，`insertInt/insertStr/deleteRangeInt/deleteRangeStr/sliceInt/sliceStr` 增加索引与区间越界钳制（区间统一为半开 [from, to)），补全 `lastIndexInt/lastIndexString/countInt/countString/equalInt/equalStr/sliceInt/sliceStr/copyInt/copyStr` 共 10 个函数（模块函数数 22→32）；`std.bytes`/`std.path`/`std.filepath` 重写——bytes 新增 `sliceBytes` 内部辅助统一单次 resize + 直写，`join` 参数由 `bytes[][]` 修正为 `bytes[]` 并预计算总长一次 resize，`split` 改用条件循环并支持空分隔符与末尾空段（Go bytes.Split 语义），补全 `lastIndex/clone/compare`；path 的 `join/clean` 改用 `string[]` 缓冲 + 线性 join、`clean` 的 `..` 回退改用 `resize(len-1)` 原地缩尾、`dir/base/ext` 改用 `lastIndexOf` + 单次切片；filepath 纯字符串函数委托 `std.path`，`split` 改用两次单次切片。`std.math.big` 性能重写——内部数值统一为低位在前 `int[]`，输入字符串仅解析一次；`divAbs/modAbs` 由逐位减法循环（O(10ⁿ)）改为竖式长除试商 0..9（O(n·m)），消除所有逐字符前置拼接与过时的 `+ ""` 副本 hack；核心字符串模块性能重写——`std.string.join` 直连 C 层 `ax_str_join`、`trimPrefix/trimSuffix/trimLeft/trimRight/fields` 改用 `ax_str_slice_cp` 单次切片、`codepointAt` 直连 `ax_str_codepoint_at`，新增 `slice`；`std.strconv` 整数格式化改为高位优先单次 join、解析/转义改用 `codepointAt`，修复 `unquote` 末尾 `\xNN` 与 `option<int>` 解包，补全 `formatHex/formatOct/formatBin/quoteRune/isValidInt`；`std.hex` 重写为缓冲 + join，补全 `encodeByte/decodeToString/isValid`。同步修复 C 层 `ax_str_join/ax_str_join_arena` 的 SSO 短字符串分隔符悬垂指针问题（纯 C11）。标准局部 `var` 声明已全部替换为显式类型声明；对 compress/zip、crypto/md5、os/exec、os/user、db/sqlite 等 stub 模块进行实质性重写，补全 isZip/readAndClose、sumHex/sumStringHex/sumFileHex、start/runAndOutput、homeDir/uid/gid/username 等函数；base64/base32/utf16 输出改为先积累 string[] 再 std.string.join，避免循环内 O(n²) 字符串拼接；flag.ax 模块级常量由 var 改为 const（const AX_FLAG_BOOL/INT/STRING/MAX），局部变量统一 C 风格显式类型，新增 usage() 返回帮助文本；net/http.ax、os/user.ax 适配新编译器移动检查与 int32 显式转换；新增 std.unicode.utf32（encode/decode/runeCount）；按 O-21 语义清除标准库全部已废除的 free() 调用（资源随作用域自动释放）。模块总数由 53 增至 61。
> **跨项目铁律**：所有涉及及生成的 C 代码 / GCC 源码，均必须使用标准 C（C11），不得使用任何 GNU/Clang 扩展。

---

## 一、模块概览

axlang 标准库共 **75 个模块**（`STDLIB_MODULES` 注册数），全部位于 `axc/std/` 目录及其子目录，通过 `import std.xxx` 导入。成员名统一使用 camelCase（如 `std.io.readLine`）。

与编译器内建模块（`INTERNAL_BUILTINS`：db/fmt/log/maps/reflect/sort/unique）严格互斥，不得并存。

| 模块 | 源文件 | 函数数 | 说明 |
|------|--------|--------|------|
| `std.errors` | `axc/std/errors.ax` | 3 | 错误类型定义（newError/Is/As，纯 ax，映射编译器内建 errors.new/is/as） |
| `std.file` | `axc/std/file.ax` | 21 | 文件读写（open/create/append/read/writeLine/close/readLines/writeAllLines 等） |
| `std.io` | `axc/std/io.ax` | 8 | 标准输入输出（readLine/readFile/write/writeLine/writeErr/readln/kbHit/getCh） |
| `std.io.fs` | `axc/std/io/fs.ax` | 10 | 文件系统抽象（FS 接口/FSFile/Open/Stat/ReadDir/Glob/FileInfo/DirEntry/DirFS/ValidPath，纯 ax + std.file/std.filepath，对标 Go io/fs） |
| `std.json` | `axc/std/json.ax` | 3 | JSON 解析与序列化（stringify/marshalIndent/valid） |
| `std.math` | `axc/std/math.ax` | 36 | 数学函数（abs/sin/cos/sqrt/exp/log 等） |
| `std.os` | `axc/std/os.ax` | 24 | 操作系统接口（getenv/envOr/userHomeDir/userCacheDir/userConfigDir/tempDir/getwd/chdir/getpid/getppid/hostname/setenv/unsetenv/getpagesize/getuid/getgid/geteuid/getegid/getgroups/executable/exeDir/exit/args/environ） |
| `std.rand` | `axc/std/rand.ax` | 3 | 随机数生成（int/float/seed） |
| `std.strconv` | `axc/std/strconv.ax` | 11 | 字符串转数值（itoa/formatUint/formatInt 等） |
| `std.string` | `axc/std/string.ax` | 25 | 字符串操作（compare/contains/indexOf/toUpper/toLower 等） |
| `std.sync` | `axc/std/sync.ax` | 10 | 同步原语（mutexLock/rwmutexLock/waitgroupAdd 等） |
| `std.time` | `axc/std/time.ax` | 29 | 时间处理（nowMs/now/sleep/unix/date/dateLocal/parts/utcParts/formatTime/formatTimeUTC/toString/toStringUTC/isoString/parseTime/round/truncate/formatDuration 等，纯 ax 格式化与解析） |
| `std.bytes` | `axc/std/bytes.ax` | 21 | 字节数组操作（contains/equal/compare/index/lastIndex/clone/split/join 等，含内部 sliceBytes） |
| `std.bufio` | `axc/std/bufio.ax` | 11 | 缓冲 I/O（newReader/newWriter/scanner/readLine/readAll/readLines/write/writeLine/writeLines/scan/close） |
| `std.chan` | `axc/std/chan.ax` | 10 | 通道原语（channelInit/channelDestroy/channelSend/channelTrySend/channelReceive/channelTryReceive/channelClose/channelClosed/channelLen/channelCap，C 原语包装） |
| `std.csv` | `axc/std/csv.ax` | 8 | CSV 读写（readAll/write/parseLine/parseAll/formatLine/writeAll，引号感知解析） |
| `std.sort` | `axc/std/sort.ax` | 9 | 原地堆排序 O(n log n)（ints/strings/float64s/intsAreSorted/stringsAreSorted/float64sAreSorted/searchInts/searchStrings/searchFloat64s，纯 ax） |
| `std.filepath` | `axc/std/filepath.ax` | 12 | 路径操作（rel/join/dir/base/ext/split/clean/abs 等） |
| `std.atomic` | `axc/std/atomic.ax` | 4 | 原子操作（addInt/loadInt/storeInt/compareAndSwapInt） |
| `std.async` | `axc/std/async.ax` | 4 | Future 句柄操作（asyncCreate/asyncIsDone/asyncDestroy/asyncPollUntil，C 原语包装） |
| `std.future` | `axc/std/future.ax` | 3 | Future 结果读取与销毁（futureIsDone/futureDestroy/futureResult，C 原语包装） |
| `std.alloc` | `axc/std/alloc.ax` | 11 | 自定义分配器（use/reset/release：bump 静态池；arena_create/alloc/free 等：per-container 区域分配） |
| `std.net.url` | `axc/std/net/url.ax` | 13 | URL 解析/组装/相对引用解析与百分号编解码（parseUrl/splitUrl/buildUrl/resolveUrl/urlEncode/urlDecode/queryEscape/queryUnescape/pathEscape/pathUnescape/parseQuery/queryGet/encodeQuery，纯 ax 实现） |
| `std.flag` | `axc/std/flag.ax` | 12 | 命令行标志解析（defineBool/defineInt/defineString/parse/getBool/getInt/getString/nFlag/arg/nArg/args/cleanup，纯 ax） |
| `std.env` | `axc/std/env.ax` | 4 | 环境变量增值（expand/clearenv/exists/all，C 原语包装） |
| `std.log` | `axc/std/log.ax` | 10 | 日志输出（print/println/printf/fatal/fatalf/panic/panicf/setPrefix/setFlags/setOutput，C 原语包装） |
| `std.signal` | `axc/std/signal.ax` | 7 | 信号处理（signal/ignore/reset/raise/kill/sigprocmask/signalName，C 原语包装 + 纯 ax 查表） |
| `std.slices` | `axc/std/slices.ax` | 32 | 切片操作（contains/index/lastIndex/count/equal/reverse/clone/slice/copy/fill/insert/deleteRange/min/max/sum/concat 的 int/string/float 变体，纯 ax） |
| `std.base64` | `axc/std/base64.ax` | 2 | Base64 编解码（encode/decode，纯 ax） |
| `std.hex` | `axc/std/hex.ax` | 2 | 十六进制编解码（encode/decode，纯 ax） |
| `std.crypto.sha1` | `axc/std/crypto/sha1.ax` | 3 | SHA-1 哈希（sum/sumString/sumFile，C 原语包装） |
| `std.crypto.sha256` | `axc/std/crypto/sha256.ax` | 3 | SHA-256 哈希（sum/sumString/sumFile，C 原语包装） |
| `std.crypto.sha512` | `axc/std/crypto/sha512.ax` | 3 | SHA-512 哈希（sum/sumString/sumFile，C 原语包装） |
| `std.crypto.md5` | `axc/std/crypto/md5.ax` | 3 | MD5 哈希（sum/sumString/sumFile，C 原语包装，stub） |
| `std.crypto.aes` | `axc/std/crypto/aes.ax` | 5 | AES 加密（newCipher/encrypt/decrypt/encryptFile/decryptFile，C 原语包装，需 OpenSSL） |
| `std.crypto.cipher` | `axc/std/crypto/cipher.ax` | 12 | 块加密接口与模式（Block 类，cbcEncrypt/cbcDecrypt/ctrCrypt/cfbEncrypt/cfbDecrypt/ofbCrypt，xorBytes/copyBytes 辅助，纯 ax，对标 Go crypto/cipher） |
| `std.crypto.hmac` | `axc/std/crypto/hmac.ax` | 4 | HMAC 消息认证码（newMac/sum/sumString/sumFile，C 原语包装，需 OpenSSL） |
| `std.crypto.tls` | `axc/std/crypto/tls.ax` | 7 | TLS 客户端（ctxNew/ctxSetCaFile/ctxFree/connect/send/recv/close，C 原语包装，需 OpenSSL） |
| `std.crypto.rand` | `axc/std/crypto/rand.ax` | 3 | 加密安全随机数（intN/bytes/read，C 原语包装） |
| `std.crypto.subtle` | `axc/std/crypto/subtle.ax` | 5 | 恒定时间比较（constantTimeCompare/constantTimeEq/constantTimeByteEq/constantTimeLessOrEq/constantTimeCopy，纯 ax，对标 Go crypto/subtle） |
| `std.hash` | `axc/std/hash.ax` | 10 | 哈希算法（adler32/crc32/crc64/fnv32/fnv64 及其 Update/String 变体，纯 ax） |
| `std.math.cmp` | `axc/std/math/cmp.ax` | 2 | 有序值比较（compare/less，C 原语包装） |
| `std.encoding.ascii85` | `axc/std/encoding/ascii85.ax` | 2 | ASCII85 编解码（encode/decode，RFC 1924，纯 ax，对标 Go encoding/ascii85） |
| `std.encoding.base32` | `axc/std/encoding/base32.ax` | 2 | Base32 编解码（encode/decode，纯 ax） |
| `std.encoding.binary` | `axc/std/encoding/binary.ax` | 20 | 二进制读写（size/putUint*/getUint*/putInt*/getInt*/putUvarint/getUvarint/uvarintSize/putVarint/getVarint/varintSize，纯 ax，对标 Go encoding/binary） |
| `std.encoding.xml` | `axc/std/encoding/xml.ax` | 15 | XML 序列化与文本工具（marshal/unmarshal/escape/escapeText/unescape/valid/cdata/wrap/parseAttrs/stripTags + 内部辅助，纯 ax + 对象级 C 原语） |
| `std.encoding.pem` | `axc/std/encoding/pem.ax` | 3 | PEM 数据块编解码（Block 类与 Encode/Decode，RFC 7468，纯 ax，对标 Go encoding/pem） |
| `std.encoding.asn1` | `axc/std/encoding/asn1.ax` | 15 | ASN.1 DER 编解码（makeTag/encodeLength/wrapTLV/marshalSequence/marshalSet/unmarshalSequence/unmarshalSet 等，纯 ax，对标 Go encoding/asn1） |
| `std.path` | `axc/std/path.ax` | 6 | 斜杠分隔路径操作（join/dir/base/ext/clean/isAbs，纯 ax） |
| `std.locale` | `axc/std/locale.ax` | 2 | 本地化（setlocale/localeconv，C 原语包装） |
| `std.unicode.utf8` | `axc/std/unicode/utf8.ax` | 14 | UTF-8 处理（valid/runeCount/decodeRune/runeStart/encodeRune/runeLen/isDigit/isAlpha/isSpace/isLower/isUpper/isAlnum/toUpper/toLower，纯 ax） |
| `std.unicode.utf16` | `axc/std/unicode/utf16.ax` | 3 | UTF-16 编解码（encode/decode/runeCount，纯 ax） |
| `std.unicode.utf32` | `axc/std/unicode/utf32.ax` | 3 | UTF-32 编解码（encode/decode/runeCount，纯 ax） |
| `std.regexp` | `axc/std/regexp.ax` | 16 | 正则表达式（纯 ax Thompson NFA + 有序 Pike VM，线性时间、码点索引：compile/isValid/isMatch/fullMatch/matches/find/findIndex/findString/findAllIndex/findAll/replace/replaceFirst/split/splitN/quoteMeta/regexp_free） |
| `std.compress.gzip` | `axc/std/compress/gzip.ax` | 4 | gzip 压缩（compress/decompress/compressFile/decompressFile，C 原语包装，需 zlib） |
| `std.compress.zlib` | `axc/std/compress/zlib.ax` | 5 | zlib 压缩（compress/decompress/compressLevel/compressFile/decompressFile，C 原语包装，需 zlib） |
| `std.compress.bzip2` | `axc/std/compress/bzip2.ax` | 2 | bzip2 压缩（compress/decompress，C 原语包装，需 libbzip2） |
| `std.compress.flate` | `axc/std/compress/flate.ax` | 2 | DEFLATE 压缩（compress/decompress，C 原语包装，需 zlib） |
| `std.compress.zip` | `axc/std/compress/zip.ax` | 3 | ZIP 归档（open/read/close，C 原语包装，stub） |
| `std.compress.tar` | `axc/std/compress/tar.ax` | 2 | TAR 归档（read/write，C 原语包装，stub） |
| `std.compress.lzw` | `axc/std/compress/lzw.ax` | 2 | LZW 压缩/解缩压（compress/decompress，纯 ax，变长码位 9-16 位，MSB 优先打包） |
| `std.container.heap` | `axc/std/container/heap.ax` | 9 | 堆操作（heapInitInt/heapPushInt/heapPopInt/heapRemoveInt/heapFixInt/heapTopInt/heapLenInt，纯 ax 最小堆，对标 Go container/heap） |
| `std.container.list` | `axc/std/container/list.ax` | 14 | 双向链表（ListNew/ElementNew/Init/Len/Front/Back/PushFront/PushBack/InsertAfter/InsertBefore/Remove/MoveToFront/MoveToBack/Next/Prev，纯 ax，对标 Go container/list） |
| `std.container.ring` | `axc/std/container/ring.ax` | 9 | 环形链表（RingNew/Len/Next/Prev/Link/Unlink/Move/Each，纯 ax，对标 Go container/ring） |
| `std.context` | `axc/std/context.ax` | 6 | 上下文传递与取消（Background/TODO/WithCancel/WithDeadline/WithTimeout/WithValue，纯 ax，对标 Go context） |
| `std.math.big` | `axc/std/math/big.ax` | 14 | 任意精度整数（bigStripSign/bigStripLeadingZeros/bigCmpAbs/bigAddAbs/bigSubAbs/bigMulAbs/bigDivAbs/bigSignOf/add/mul/div/mod/bigModAbs/gcd，纯 ax） |
| `std.math.bits` | `axc/std/math/bits.ax` | 47 | 整数位操作（leadingZeros/trailingZeros/onesCount/bitLen/bitsSize/reverse/reverseBytes/rotateLeft/rotateRight 的 8/16/32/64 位变体，以及 add/sub/mul 溢出检测，纯 ax，对标 Go math/bits） |
| `std.math.cmplx` | `axc/std/math/cmplx.ax` | 3 | 复数运算（Cmplx 类与 CmplxNew/Conj/Abs2 模块级函数，纯 ax，对标 Go math/cmplx） |
| `std.mime` | `axc/std/mime.ax` | 2 | MIME 类型与文件扩展名互查（TypeByExtension/ExtensionsByType，纯 ax，对标 Go mime） |
| `std.mime.multipart` | `axc/std/mime/multipart.ax` | 1 | 多部分 MIME 消息构造（Writer 类与 NewWriter，纯 ax，对标 Go mime/multipart） |
| `std.mime.quotedprintable` | `axc/std/mime/quotedprintable.ax` | 2 | Quoted-Printable 编解码（Encode/Decode，纯 ax，对标 Go mime/quotedprintable） |
| `std.iter` | `axc/std/iter.ax` | 4 | 迭代器（seq/rangeSeq/mapIter/filter，纯 ax） |
| `std.net.http` | `axc/std/net/http.ax` | 4 | HTTP/HTTPS 客户端（get/post/getStatus/postStatus，纯 ax，依赖 std.net.socket + std.crypto.tls） |
| `std.net.mail` | `axc/std/net/mail.ax` | 12 | 邮件地址与消息结构（Address/Message 类，parseAddress/parseAddressList，formatAddress/formatAddressList，newMessage，纯 ax，依赖 std.string.slice，对标 Go net/mail） |
| `std.net.smtp` | `axc/std/net/smtp.ax` | 4 | SMTP 客户端（Client 类与 dial/send/sendMail，依赖 std.net.socket 和 std.net.mail，纯 ax，对标 Go net/smtp） |
| `std.net.socket` | `axc/std/net/socket.ax` | 4 | TCP Socket（connect/send/recv/close，C 原语包装） |
| `std.os.exec` | `axc/std/os/exec.ax` | 5 | 外部命令执行（command/start/run/output/runAndOutput，ax 层薄包装 axrt_os C 原语） |
| `std.os.user` | `axc/std/os/user.ax` | 6 | 用户信息查询（current/lookup/homeDir/uid/gid/username，ax 层薄包装 axrt_core C 原语 + std.os） |
| `std.assert` | `axc/std/assert.ax` | 4 | 测试断言（assertTrue/assertFalse/assertEqInt/assertEqStr，纯 ax） |
| `std.db.sqlite` | `axc/std/db/sqlite.ax` | 11 | SQLite 数据库（open/exec/prepare/bindText/bindInt/step/columnText/columnInt/columnCount/finalize/close，C 原语包装，需 libsqlite3） |

**合计：75 个模块（STDLIB_MODULES 计数），约 650+ 个 public 函数（概览表求和基准）**

---

## 二、逐模块函数详情

### 2.1 std.errors —— 错误类型

源文件：`axc/std/errors.ax`

> 直接调用编译器内建 errors.new / errors.is / errors.as，在 codegen_expr.rs 中直接映射为 ax_err_new / ax_err_is / ax_err_as C 原语，无需在 module_sig()、codegen_expr.rs、compile.rs、axc_stdlib.h、axrt 中注册。2026-12-24 重写统一 `/** ... */` 风格。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `newError` | `newError(msg: string) -> error` | 创建一个新的 error，错误码固定为 1，消息为 msg | `msg` (string) - 错误消息文本 | `error` - 新创建的 error 实例 |
| `Is` | `Is(err: error, target: error) -> int` | 判断 err 是否等于 target | `err` (error) - 被比较的 error；`target` (error) - 目标 error | `int` - 1 表示相等，0 表示不相等 |
| `As` | `As(err: error, target: ref error) -> int` | 尝试将 err 断言为 target 类型 | `err` (error) - 被断言的 error；`target` (ref error) - 断言结果输出目标 | `int` - 1 表示断言成功，0 表示失败 |

---

### 2.2 std.file —— 文件读写

源文件：`axc/std/file.ax`

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `open` | `open(path: string) -> File` | 打开指定路径的文件 | `path` (string) - 文件路径 | `File` - 文件句柄 |
| `create` | `create(path: string) -> File` | 创建并打开指定路径的文件 | `path` (string) - 文件路径 | `File` - 文件句柄 |
| `append` | `append(path: string) -> File` | 以追加模式打开指定路径的文件 | `path` (string) - 文件路径 | `File` - 文件句柄 |
| `remove` | `remove(path: string) -> int` | 删除指定路径的文件 | `path` (string) - 文件路径 | `int` - 0 表示成功，非 0 表示失败 |
| `rename` | `rename(old_path: string, new_path: string) -> int` | 重命名文件 | `old_path` (string) - 原文件路径；`new_path` (string) - 新文件路径 | `int` - 0 表示成功，非 0 表示失败 |
| `exists` | `exists(path: string) -> int` | 判断路径是否存在 | `path` (string) - 待判断的路径 | `int` - 1 表示存在，0 表示不存在 |
| `mkdir` | `mkdir(path: string) -> int` | 创建目录 | `path` (string) - 目录路径 | `int` - 0 表示成功，非 0 表示失败 |
| `isDir` | `isDir(path: string) -> int` | 判断路径是否为目录 | `path` (string) - 待判断的路径 | `int` - 1 表示是目录，0 表示不是 |
| `isFile` | `isFile(path: string) -> int` | 判断路径是否为普通文件 | `path` (string) - 待判断的路径 | `int` - 1 表示是普通文件，0 表示不是 |
| `size` | `size(path: string) -> int` | 返回文件大小（字节） | `path` (string) - 文件路径 | `int` - 文件大小（字节），失败返回 -1 |
| `modTime` | `modTime(path: string) -> int` | 返回文件修改时间（Unix 时间戳，秒） | `path` (string) - 文件路径 | `int` - 修改时间（秒），失败返回 -1 |
| `writeAll` | `writeAll(path: string, s: string) -> int` | 将字符串 s 写入指定路径的文件 | `path` (string) - 文件路径；`s` (string) - 要写入的字符串 | `int` - 0 表示成功，非 0 表示失败 |
| `chmod` | `chmod(path: string, mode: int) -> int` | 修改文件权限模式 | `path` (string) - 文件路径；`mode` (int) - 权限模式 | `int` - 0 表示成功，非 0 表示失败 |
| `chtimes` | `chtimes(path: string, atime: int, mtime: int) -> int` | 修改文件访问时间和修改时间 | `path` (string) - 文件路径；`atime` (int) - 访问时间；`mtime` (int) - 修改时间 | `int` - 0 表示成功，非 0 表示失败 |
| `tempFile` | `tempFile(dir: string, prefix: string) -> File` | 在指定目录创建带前缀的临时文件 | `dir` (string) - 目录路径；`prefix` (string) - 文件名前缀 | `File` - 临时文件句柄 |
| `readAll` | `readAll(f: File) -> string` | 读取文件 f 的全部内容 | `f` (File) - 文件句柄 | `string` - 文件全部内容 |
| `write` | `write(f: File, s: string) -> int` | 将字符串 s 写入文件 f | `f` (File) - 文件句柄；`s` (string) - 要写入的字符串 | `int` - 写入的字节数或状态码 |
| `writeLine` | `writeLine(f: File, s: string) -> int` | 将字符串 s 换行写入文件 f | `f` (File) - 文件句柄；`s` (string) - 要写入的字符串 | `int` - 写入的字节数或状态码 |
| `close` | `close(f: File) -> void` | 关闭文件 f，释放底层句柄资源 | `f` (File) - 文件句柄 | 无 |
| `readLines` | `readLines(f: File) -> string[]` | 逐行读取文件 f 的全部内容，每行不含换行符 | `f` (File) - 文件句柄 | `string[]` - 所有行的数组 |
| `writeAllLines` | `writeAllLines(f: File, lines: string[]) -> int` | 将字符串数组 lines 的每一行写入文件 f，每行自动补换行符 | `f` (File) - 文件句柄；`lines` (string[]) - 要写入的行数组 | `int` - 写入的总字节数（含换行符），任意行失败返回 -1 |

---

### 2.3 std.io —— 标准输入输出

源文件：`axc/std/io.ax`

> 对标 Go io / C 标准 I/O。ax 层优先使用编译器内建能力（print / println / readln / readFile / writeFile，无需 import），仅在内建无法覆盖的场景下通过 extern "C" 声明 + unsafe 块调用 axrt C 原语。2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `readLine` | `readLine(out: ref string) -> int` | 从标准输入读取一行，存入 out | `out` (ref string) - 存储读取内容的输出参数 | `int` - 0 表示成功，1 表示 EOF 且未读取任何字符 |
| `readFile` | `readFile(path: string, out: ref string) -> int` | 读取指定路径文件的全部内容，存入 out | `path` (string) - 文件路径；`out` (ref string) - 存储文件内容的输出参数 | `int` - 0 表示成功，非 0 表示失败 |
| `write` | `write(s: string) -> void` | 将字符串 s 输出到标准输出（不换行），委托内建 print(s) | `s` (string) - 要输出的字符串 | 无 |
| `writeLine` | `writeLine(s: string) -> void` | 将字符串 s 输出到标准输出并换行，委托内建 println(s) | `s` (string) - 要输出的字符串 | 无 |
| `writeErr` | `writeErr(s: string) -> void` | 将字符串 s 输出到标准错误，不换行 | `s` (string) - 要输出的字符串 | 无 |
| `readln` | `readln() -> string` | 从标准输入读取一行并返回（不含换行），EOF 时返回空字符串 | 无 | `string` - 读取的一行内容；EOF 时返回 "" |
| `kbHit` | `kbHit() -> int` | 非阻塞检查标准输入是否有按键可读，不等待 Enter | 无 | `int` - 1 表示有按键可读，0 表示无按键 |
| `getCh` | `getCh() -> int` | 读取一个字符，不等待 Enter，无按键时返回 -1 | 无 | `int` - 读取的字符（ASCII 码），无按键返回 -1 |

---

### 2.4 std.json —— JSON 解析与序列化

源文件：`axc/std/json.ax`

> 对标 Go encoding/json。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用，不引入 ax 编译器内建能力。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `stringify` | `stringify(v: object) -> string` | 将对象 v 序列化为 JSON 字符串 | `v` (object) - 要序列化的对象 | `string` - JSON 格式的字符串 |
| `marshalIndent` | `marshalIndent(v: object, prefix: string, indent: string) -> string` | 将对象 v 序列化为带缩进的 JSON 字符串 | `v` (object) - 要序列化的对象；`prefix` (string) - 每行前缀；`indent` (string) - 缩进字符串 | `string` - 带缩进的 JSON 格式字符串 |
| `valid` | `valid(s: string) -> int` | 判断字符串 s 是否为合法的 JSON | `s` (string) - 待判断的字符串 | `int` - 1 表示合法，0 表示非法 |

#### ⚠️ json 模块与 STDLIB-STATUS.json 的不一致说明

经核对 `axc/std/json.ax` 实际源码与 `STDLIB-STATUS.json` 中的 json 模块条目，存在以下不一致：

| 项目 | `axc/std/json.ax` 实际 | `STDLIB-STATUS.json` 记录 | 说明 |
|------|------------------------|--------------------------|------|
| `parse` | **不存在** | 列为 `(s: string) -> result<map<string, object>>`，状态 `implemented` | `json.ax` 第 10-11 行注释说明：`json.parse` 返回 `result<map<string, object>>`，涉及运行时结果类型，当前 ax 源码层先不独立包装，可继续沿用内建模块或后续补齐。实际源码中没有 `parse` 函数。 |
| `stringify` | `(v: object) -> string` | `(v: object) -> string` | 一致 |
| `marshalIndent` | `(v: object, prefix: string, indent: string) -> string` | `(v: object, prefix: string, indent: string) -> string` | 一致 |
| `valid` | `(s: string) -> int`（返回 1/0） | `(s: string) -> bool` | 返回类型不一致：实际 ax 源码返回 `int`（1 合法，0 非法），STDLIB-STATUS.json 记录为 `bool` |

**建议**：以 `axc/std/json.ax` 实际源码为准。若需要 `parse` 功能，可暂时沿用编译器内建模块，或后续在 ax 层补齐。

---

### 2.5 std.math —— 数学函数

源文件：`axc/std/math.ax`

> 对标 Go math / C math.h。ax 层仅包装 axrt C 原语及 C 标准库 math.h 函数，通过 extern "C" 声明 + unsafe 块调用。2026-12-24 重写统一 `/** ... */` 风格，所有 ax 层签名中的 `int32` 改为 ax 内建 `int`（sign/equals/compare/isNaN/isInf/signbit/ldexp/frexp 等）。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `abs` | `abs(x: float) -> float` | 返回 x 的绝对值 | `x` (float) - 输入浮点数 | `float` - x 的绝对值 |
| `max` | `max(a: float, b: float) -> float` | 返回 a 和 b 中的较大值 | `a` (float) - 第一个浮点数；`b` (float) - 第二个浮点数 | `float` - 较大值 |
| `min` | `min(a: float, b: float) -> float` | 返回 a 和 b 中的较小值 | `a` (float) - 第一个浮点数；`b` (float) - 第二个浮点数 | `float` - 较小值 |
| `sqrt` | `sqrt(x: float) -> float` | 返回 x 的平方根 | `x` (float) - 输入浮点数 | `float` - x 的平方根 |
| `pow` | `pow(a: float, b: float) -> float` | 返回 a 的 b 次幂 | `a` (float) - 底数；`b` (float) - 指数 | `float` - a 的 b 次幂 |
| `exp` | `exp(x: float) -> float` | 返回 e 的 x 次幂 | `x` (float) - 指数 | `float` - e 的 x 次幂 |
| `log` | `log(x: float) -> float` | 返回 x 的自然对数 | `x` (float) - 输入浮点数 | `float` - x 的自然对数 |
| `sin` | `sin(x: float) -> float` | 返回 x 的正弦值（弧度） | `x` (float) - 角度（弧度） | `float` - 正弦值 |
| `cos` | `cos(x: float) -> float` | 返回 x 的余弦值（弧度） | `x` (float) - 角度（弧度） | `float` - 余弦值 |
| `tan` | `tan(x: float) -> float` | 返回 x 的正切值（弧度） | `x` (float) - 角度（弧度） | `float` - 正切值 |
| `ceil` | `ceil(x: float) -> float` | 返回不小于 x 的最小整数（向上取整） | `x` (float) - 输入浮点数 | `float` - 向上取整后的值 |
| `floor` | `floor(x: float) -> float` | 返回不大于 x 的最大整数（向下取整） | `x` (float) - 输入浮点数 | `float` - 向下取整后的值 |
| `round` | `round(x: float) -> float` | 返回 x 四舍五入后的整数 | `x` (float) - 输入浮点数 | `float` - 四舍五入后的值 |
| `sign` | `sign(x: float) -> int` | 返回 x 的符号，正数返回 1，负数返回 -1，零返回 0 | `x` (float) - 输入浮点数 | `int` - 符号值（1/-1/0） |
| `mod` | `mod(x: float, y: float) -> float` | 返回 x 除以 y 的余数（浮点取模） | `x` (float) - 被除数；`y` (float) - 除数 | `float` - 余数 |
| `equals` | `equals(a: float, b: float, eps: float) -> int` | 判断 a 和 b 是否在 eps 容差范围内相等 | `a` (float) - 第一个浮点数；`b` (float) - 第二个浮点数；`eps` (float) - 容差 | `int` - 1 表示相等，0 表示不相等 |
| `compare` | `compare(a: float, b: float) -> int` | 比较 a 和 b | `a` (float) - 第一个浮点数；`b` (float) - 第二个浮点数 | `int` - -1 表示 a<b，0 表示 a=b，1 表示 a>b |
| `exp2` | `exp2(x: float) -> float` | 返回 2 的 x 次幂 | `x` (float) - 指数 | `float` - 2 的 x 次幂 |
| `log10` | `log10(x: float) -> float` | 返回 x 的以 10 为底的对数 | `x` (float) - 输入浮点数 | `float` - x 的以 10 为底的对数 |
| `log2` | `log2(x: float) -> float` | 返回 x 的以 2 为底的对数 | `x` (float) - 输入浮点数 | `float` - x 的以 2 为底的对数 |
| `log1p` | `log1p(x: float) -> float` | 返回 ln(1 + x) | `x` (float) - 输入浮点数 | `float` - ln(1 + x) 的值 |
| `isNaN` | `isNaN(x: float) -> int` | 判断 x 是否为 NaN | `x` (float) - 输入浮点数 | `int` - 1 表示是 NaN，0 表示不是 |
| `isInf` | `isInf(x: float, sign: int) -> int` | 判断 x 是否为无穷大 | `x` (float) - 输入浮点数；`sign` (int) - 符号标志（>0 检查正无穷，<0 检查负无穷，=0 检查任意无穷） | `int` - 1 表示是无穷大，0 表示不是 |
| `signbit` | `signbit(x: float) -> int` | 判断 x 的符号位是否为负 | `x` (float) - 输入浮点数 | `int` - 1 表示符号位为负，0 表示不是 |
| `copysign` | `copysign(x: float, y: float) -> float` | 返回带 y 符号的 x 的绝对值 | `x` (float) - 输入浮点数；`y` (float) - 符号来源浮点数 | `float` - 带 y 符号的 \|x\| |
| `dim` | `dim(x: float, y: float) -> float` | 返回 max(x - y, 0) | `x` (float) - 第一个浮点数；`y` (float) - 第二个浮点数 | `float` - max(x - y, 0) 的值 |
| `ldexp` | `ldexp(x: float, exp: int) -> float` | 返回 x × 2^exp | `x` (float) - 底数；`exp` (int) - 指数 | `float` - x × 2^exp 的值 |
| `sinh` | `sinh(x: float) -> float` | 返回 x 的双曲正弦值 | `x` (float) - 输入浮点数 | `float` - 双曲正弦值 |
| `cosh` | `cosh(x: float) -> float` | 返回 x 的双曲余弦值 | `x` (float) - 输入浮点数 | `float` - 双曲余弦值 |
| `tanh` | `tanh(x: float) -> float` | 返回 x 的双曲正切值 | `x` (float) - 输入浮点数 | `float` - 双曲正切值 |
| `asin` | `asin(x: float) -> float` | 返回 x 的反正弦值（弧度） | `x` (float) - 输入浮点数 | `float` - 反正弦值（弧度） |
| `acos` | `acos(x: float) -> float` | 返回 x 的反余弦值（弧度） | `x` (float) - 输入浮点数 | `float` - 反余弦值（弧度） |
| `atan` | `atan(x: float) -> float` | 返回 x 的反正切值（弧度） | `x` (float) - 输入浮点数 | `float` - 反正切值（弧度） |
| `atan2` | `atan2(y: float, x: float) -> float` | 返回 y/x 的反正切值（考虑象限，弧度） | `y` (float) - 分子；`x` (float) - 分母 | `float` - 反正切值（弧度） |
| `hypot` | `hypot(p: float, q: float) -> float` | 返回 sqrt(p² + q²) | `p` (float) - 第一个浮点数；`q` (float) - 第二个浮点数 | `float` - sqrt(p² + q²) 的值 |
| `cbrt` | `cbrt(x: float) -> float` | 返回 x 的立方根 | `x` (float) - 输入浮点数 | `float` - x 的立方根 |
| `trunc` | `trunc(x: float) -> float` | 返回 x 向零取整的整数部分 | `x` (float) - 输入浮点数 | `float` - 向零取整后的值 |
| `frexp` | `frexp(f: float) -> (float, int)` | 将 f 分解为尾数和 2 的幂指数 | `f` (float) - 输入浮点数 | `(float, int)` - 尾数和指数 |

---

### 2.6 std.os —— 操作系统接口

源文件：`axc/std/os.ax`

> 对标 Go os / C stdlib。ax 层薄包装 `axrt_os.c` 原语（`extern "C"` + `unsafe`），对外统一返回 `int`（桥接层 `int32` 显式转换），`/** ... */` 文档注释。
> Windows 下路径/主机名/可执行文件/环境变量读写与枚举全部经宽字符 API 转 UTF-8，中文路径与中文环境变量不乱码；`setenv`/`unsetenv` 同时同步 Win32 环境块与 CRT 环境块；`getppid` 在 Windows 走 `CreateToolhelp32Snapshot` 真实查询。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `getenv` | `getenv(name: string) -> string` | 获取环境变量 name 的值（对标 Go os.Getenv） | `name` (string) - 环境变量名 | `string` - 环境变量值，未设置返回空字符串（无法区分「未设置」与「设为空串」） |
| `envOr` | `envOr(name: string, def: string) -> string` | 读取环境变量，未设置或为空串时返回默认值 | `name` (string) - 环境变量名；`def` (string) - 默认值 | `string` - 环境变量值或 def |
| `userHomeDir` | `userHomeDir() -> string` | 返回当前用户的主目录路径（对标 Go os.UserHomeDir） | 无 | `string` - 用户主目录路径；无法确定返回空字符串 |
| `userCacheDir` | `userCacheDir() -> string` | 返回当前用户的缓存目录路径（对标 Go os.UserCacheDir） | 无 | `string` - Windows 取 LOCALAPPDATA（回退 USERPROFILE）；Unix 取 XDG_CACHE_HOME（回退 $HOME/.cache） |
| `userConfigDir` | `userConfigDir() -> string` | 返回当前用户的配置目录路径（对标 Go os.UserConfigDir） | 无 | `string` - Windows 取 APPDATA（回退 USERPROFILE）；Unix 取 XDG_CONFIG_HOME（回退 $HOME/.config） |
| `tempDir` | `tempDir() -> string` | 返回系统临时目录路径（对标 Go os.TempDir） | 无 | `string` - Windows 取 TEMP（回退 TMP 再回退 "."）；Unix 取 TMPDIR（回退 /tmp） |
| `exit` | `exit(code: int) -> void` | 以退出码 code 终止当前进程 | `code` (int) - 退出码 | 无 |
| `getwd` | `getwd() -> string` | 返回当前工作目录路径（对标 Go os.Getwd） | 无 | `string` - 当前工作目录路径；失败返回空字符串 |
| `chdir` | `chdir(path: string) -> int` | 将当前工作目录切换为 path（对标 Go os.Chdir） | `path` (string) - 目标目录路径 | `int` - 0 表示成功，1 表示失败 |
| `getpid` | `getpid() -> int` | 返回当前进程 ID | 无 | `int` - 当前进程 ID |
| `getppid` | `getppid() -> int` | 返回当前进程的父进程 ID | 无 | `int` - 父进程 ID（Windows 进程快照 / Unix getppid；失败返回 0） |
| `hostname` | `hostname() -> string` | 返回主机名（对标 Go os.Hostname） | 无 | `string` - 主机名；失败返回空字符串 |
| `setenv` | `setenv(name: string, value: string) -> int` | 设置环境变量 name 为 value（对标 Go os.Setenv） | `name` (string) - 环境变量名；`value` (string) - 环境变量值 | `int` - 0 表示成功，1 表示失败 |
| `unsetenv` | `unsetenv(name: string) -> int` | 删除环境变量 name（对标 Go os.Unsetenv） | `name` (string) - 环境变量名 | `int` - 0 表示成功，1 表示失败 |
| `getpagesize` | `getpagesize() -> int` | 返回系统页面大小（字节） | 无 | `int` - 系统页面大小（字节） |
| `getuid` | `getuid() -> int` | 返回当前用户 ID（对标 Go os.Getuid） | 无 | `int` - 当前用户 ID（Windows 返回 0） |
| `getgid` | `getgid() -> int` | 返回当前组 ID（对标 Go os.Getgid） | 无 | `int` - 当前组 ID（Windows 返回 0） |
| `geteuid` | `geteuid() -> int` | 返回当前有效用户 ID（对标 Go os.Geteuid） | 无 | `int` - 当前有效用户 ID（Windows 返回 0） |
| `getegid` | `getegid() -> int` | 返回当前有效组 ID（对标 Go os.Getegid） | 无 | `int` - 当前有效组 ID（Windows 返回 0） |
| `getgroups` | `getgroups() -> int[]` | 返回当前用户所属的组 ID 列表（对标 Go os.Getgroups） | 无 | `int[]` - 组 ID 列表（Windows 返回空数组） |
| `executable` | `executable() -> string` | 返回当前可执行文件的路径（对标 Go os.Executable） | 无 | `string` - 可执行文件绝对路径；失败返回空字符串 |
| `exeDir` | `exeDir() -> string` | 返回当前可执行文件所在目录（纯 ax，同时识别 `\` 与 `/`） | 无 | `string` - 目录路径（不含末尾分隔符）；无分隔符或路径为空返回 "" |
| `args` | `args() -> string[]` | 返回命令行位置参数列表（不含程序名本身，对标 Go os.Args[1:]） | 无 | `string[]` - 命令行位置参数数组；无参数时为空数组 |
| `environ` | `environ() -> string[]` | 返回所有环境变量 "KEY=VALUE" 数组（对标 Go os.Environ） | 无 | `string[]` - 环境变量数组，每项为 "KEY=VALUE"（Windows 遍历宽字符环境块，UTF-8 输出） |

---

### 2.7 std.rand —— 随机数生成

源文件：`axc/std/rand.ax`

> 对标 Go math/rand。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用，不引入 ax 编译器内建能力。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `int` | `int(n: int) -> int` | 返回 [0, n) 范围内的随机整数 | `n` (int) - 上限（不包含） | `int` - [0, n) 范围内的随机整数 |
| `float` | `float() -> float` | 返回 [0.0, 1.0) 范围内的随机浮点数 | 无 | `float` - [0.0, 1.0) 范围内的随机浮点数 |
| `seed` | `seed(seed: int) -> void` | 设置随机数生成器的种子 | `seed` (int) - 随机种子 | 无 |

---

### 2.8 std.strconv —— 字符串转数值

源文件：`axc/std/strconv.ax`

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `itoa` | `itoa(v: int) -> string` | 把 int 转成十进制字符串（integer to ASCII，如 42 → "42"） | `v` (int) - 要转换的整数 | `string` - 十进制字符串表示 |
| `formatUint` | `formatUint(v: int, base: int) -> string` | 将整数 v 转换为指定进制的字符串表示（无符号） | `v` (int) - 要转换的整数；`base` (int) - 进制基数 | `string` - 指定进制的字符串表示 |
| `formatInt` | `formatInt(v: int, base: int) -> string` | 将整数 v 转换为指定进制的字符串表示（有符号） | `v` (int) - 要转换的整数；`base` (int) - 进制基数 | `string` - 指定进制的字符串表示 |
| `formatHex` | `formatHex(v: int) -> string` | 将整数 v 转换为小写十六进制字符串 | `v` (int) - 要转换的整数 | `string` - 十六进制字符串 |
| `formatOct` | `formatOct(v: int) -> string` | 将整数 v 转换为八进制字符串 | `v` (int) - 要转换的整数 | `string` - 八进制字符串 |
| `formatBin` | `formatBin(v: int) -> string` | 将整数 v 转换为二进制字符串 | `v` (int) - 要转换的整数 | `string` - 二进制字符串 |
| `formatBool` | `formatBool(v: bool) -> string` | 将布尔值 v 转换为字符串 "true" 或 "false" | `v` (bool) - 要转换的布尔值 | `string` - "true" 或 "false" |
| `formatFloat` | `formatFloat(v: float) -> string` | 将浮点数 v 转换为字符串表示 | `v` (float) - 要转换的浮点数 | `string` - 浮点数的字符串表示 |
| `parseBool` | `parseBool(s: string) -> int` | 将字符串 s 解析为布尔值 | `s` (string) - 待解析的字符串 | `int` - 1 表示 true，0 表示 false，-1 表示非法 |
| `parseInt` | `parseInt(s: string, base: int) -> int` | 将字符串 s 按指定进制解析为整数 | `s` (string) - 待解析的字符串；`base` (int) - 进制基数 | `int` - 解析后的整数值 |
| `parseUint` | `parseUint(s: string, base: int) -> int` | 将字符串 s 按指定进制解析为无符号整数 | `s` (string) - 待解析的字符串；`base` (int) - 进制基数 | `int` - 解析后的无符号整数值 |
| `canBackquote` | `canBackquote(s: string) -> int` | 判断字符串 s 是否可以用反引号直接表示（不含特殊字符） | `s` (string) - 待判断的字符串 | `int` - 1 表示可以，0 表示不可以 |
| `quote` | `quote(s: string) -> string` | 将字符串 s 加上 Go 风格的双引号和转义 | `s` (string) - 要加引号的字符串 | `string` - 加引号后的字符串 |
| `unquote` | `unquote(s: string) -> string` | 去除字符串 s 的 Go 风格双引号和转义（支持 \" \\ \n \r \t \xNN） | `s` (string) - 要去引号的字符串 | `string` - 去引号后的字符串 |
| `quoteRune` | `quoteRune(cp: int) -> string` | 将单个码点转义为带单引号的字符字面量 | `cp` (int) - Unicode 码点 | `string` - 单引号包围的转义表示 |
| `isValidInt` | `isValidInt(s: string, base: int) -> int` | 校验字符串 s 是否为指定进制下的合法整数表示 | `s` (string) - 待校验字符串；`base` (int) - 进制基数 | `int` - 1 表示合法，0 表示非法 |

---

### 2.9 std.string —— 字符串操作

源文件：`axc/std/string.ax`

> 注：`string` 既是 axlang 内建类型名，也是 `std.string` 模块名。因名称冲突，调用 `std.string` 模块函数时建议使用全路径 `std.string.compare(...)`，而非短名 `string.compare(...)`（短名会被解析为内建类型 `string` 的静态方法）。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `compare` | `compare(a: string, b: string) -> int` | 字典序比较 a 和 b | `a` (string) - 第一个字符串；`b` (string) - 第二个字符串 | `int` - -1 表示 a<b，0 表示 a=b，1 表示 a>b |
| `contains` | `contains(s: string, sub: string) -> int` | 判断 s 是否包含子串 sub | `s` (string) - 主字符串；`sub` (string) - 子串 | `int` - 1 表示包含，0 表示不包含 |
| `indexOf` | `indexOf(s: string, sub: string) -> int` | 返回子串 sub 在 s 中首次出现的索引 | `s` (string) - 主字符串；`sub` (string) - 子串 | `int` - 首次出现的索引，未找到返回 -1 |
| `lastIndexOf` | `lastIndexOf(s: string, sub: string) -> int` | 返回子串 sub 在 s 中最后出现的索引 | `s` (string) - 主字符串；`sub` (string) - 子串 | `int` - 最后出现的索引，未找到返回 -1 |
| `count` | `count(s: string, substr: string) -> int` | 返回子串 substr 在 s 中非重叠出现的次数 | `s` (string) - 主字符串；`substr` (string) - 子串 | `int` - 出现次数 |
| `trim` | `trim(s: string) -> string` | 去除字符串 s 两端的空白字符 | `s` (string) - 待处理的字符串 | `string` - 去除空白后的字符串 |
| `toUpper` | `toUpper(s: string) -> string` | 将字符串 s 转换为大写 | `s` (string) - 待转换的字符串 | `string` - 大写后的字符串 |
| `toLower` | `toLower(s: string) -> string` | 将字符串 s 转换为小写 | `s` (string) - 待转换的字符串 | `string` - 小写后的字符串 |
| `repeat` | `repeat(s: string, n: int) -> string` | 将字符串 s 重复 n 次 | `s` (string) - 字符串；`n` (int) - 重复次数 | `string` - 重复后的字符串 |
| `replace` | `replace(s: string, old: string, replacement: string) -> string` | 将字符串 s 中所有 old 替换为 replacement | `s` (string) - 原字符串；`old` (string) - 被替换的子串；`replacement` (string) - 替换后的子串 | `string` - 替换后的字符串 |
| `startsWith` | `startsWith(s: string, prefix: string) -> int` | 判断 s 是否以 prefix 开头 | `s` (string) - 主字符串；`prefix` (string) - 前缀 | `int` - 1 表示是，0 表示否 |
| `endsWith` | `endsWith(s: string, suffix: string) -> int` | 判断 s 是否以 suffix 结尾 | `s` (string) - 主字符串；`suffix` (string) - 后缀 | `int` - 1 表示是，0 表示否 |
| `isDigit` | `isDigit(s: string) -> int` | 判断 s 是否全为数字字符 | `s` (string) - 待判断的字符串 | `int` - 1 表示全为数字，0 表示不是 |
| `isAlpha` | `isAlpha(s: string) -> int` | 判断 s 是否全为字母字符 | `s` (string) - 待判断的字符串 | `int` - 1 表示全为字母，0 表示不是 |
| `isSpace` | `isSpace(s: string) -> int` | 判断 s 是否全为空白字符 | `s` (string) - 待判断的字符串 | `int` - 1 表示全为空白，0 表示不是 |
| `isLower` | `isLower(s: string) -> int` | 判断 s 是否全为小写字母 | `s` (string) - 待判断的字符串 | `int` - 1 表示全为小写字母，0 表示不是 |
| `isUpper` | `isUpper(s: string) -> int` | 判断 s 是否全为大写字母 | `s` (string) - 待判断的字符串 | `int` - 1 表示全为大写字母，0 表示不是 |
| `isAlnum` | `isAlnum(s: string) -> int` | 判断 s 是否全为字母或数字 | `s` (string) - 待判断的字符串 | `int` - 1 表示全为字母或数字，0 表示不是 |
| `containsRune` | `containsRune(s: string, cp: int) -> int` | 判断 s 是否包含指定的 UTF-8 码点 cp | `s` (string) - 主字符串；`cp` (int) - 待查找的 Unicode 码点 | `int` - 1 表示包含，0 表示不包含 |
| `containsAny` | `containsAny(s: string, chars: string) -> int` | 判断 s 是否包含 chars 中的任意字符 | `s` (string) - 主字符串；`chars` (string) - 字符集 | `int` - 1 表示包含任意字符，0 表示不包含 |
| `indexAny` | `indexAny(s: string, chars: string) -> int` | 返回 chars 中任意字符在 s 中首次出现的码点索引 | `s` (string) - 主字符串；`chars` (string) - 字符集 | `int` - 首次出现的索引，未找到返回 -1 |
| `lastIndexAny` | `lastIndexAny(s: string, chars: string) -> int` | 返回 chars 中任意字符在 s 中最后出现的码点索引 | `s` (string) - 主字符串；`chars` (string) - 字符集 | `int` - 最后出现的索引，未找到返回 -1 |
| `title` | `title(s: string) -> string` | 将字符串 s 转换为标题大写（每个单词首字母大写，仅处理 ASCII） | `s` (string) - 待转换的字符串 | `string` - 标题大写后的字符串 |
| `equalFold` | `equalFold(a: string, b: string) -> int` | 忽略大小写比较两个字符串是否相等（仅处理 ASCII 大小写） | `a` (string) - 第一个字符串；`b` (string) - 第二个字符串 | `int` - 1 表示相等，0 表示不相等 |
| `toUpperRune` | `toUpperRune(c: int) -> int` | 将单个字符 c 转换为大写（仅处理 ASCII a-z<->A-Z，非 ASCII 原样返回） | `c` (int) - 待转换的字符（Unicode 码点） | `int` - 转换后的字符码点 |
| `toLowerRune` | `toLowerRune(c: int) -> int` | 将单个字符 c 转换为小写（仅处理 ASCII A-Z<->a-z，非 ASCII 原样返回） | `c` (int) - 待转换的字符（Unicode 码点） | `int` - 转换后的字符码点 |
| `slice` | `slice(s: string, from: int, to: int) -> string` | 按码点区间 [from, to) 截取子串，单次分配 O(n) | `s` (string) - 主字符串；`from` (int) - 起始索引；`to` (int) - 结束索引（不含） | `string` - 截取的子串 |

---

### 2.10 std.sync —— 同步原语

源文件：`axc/std/sync.ax`

> 注：Mutex/RWMutex/WaitGroup/Once 为 axlang 内建句柄类型，零初始化后直接使用。2026-12-24 重写：统一文件头部与大段说明块为 JSDoc 风格，`/* */` 段标改为 `/** ... */`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `mutexLock` | `mutexLock(m: ref Mutex) -> void` | 对互斥锁 m 加锁，阻塞直到获得锁 | `m` (ref Mutex) - 互斥锁引用 | 无 |
| `mutexUnlock` | `mutexUnlock(m: ref Mutex) -> void` | 对互斥锁 m 解锁 | `m` (ref Mutex) - 互斥锁引用 | 无 |
| `rwmutexLock` | `rwmutexLock(rw: ref RWMutex) -> void` | 对读写锁 rw 加写锁，阻塞直到获得锁 | `rw` (ref RWMutex) - 读写锁引用 | 无 |
| `rwmutexUnlock` | `rwmutexUnlock(rw: ref RWMutex) -> void` | 对读写锁 rw 解写锁 | `rw` (ref RWMutex) - 读写锁引用 | 无 |
| `rwmutexRLock` | `rwmutexRLock(rw: ref RWMutex) -> void` | 对读写锁 rw 加读锁，阻塞直到获得锁 | `rw` (ref RWMutex) - 读写锁引用 | 无 |
| `rwmutexRunlock` | `rwmutexRunlock(rw: ref RWMutex) -> void` | 对读写锁 rw 解读锁 | `rw` (ref RWMutex) - 读写锁引用 | 无 |
| `waitgroupAdd` | `waitgroupAdd(wg: ref WaitGroup, delta: int) -> void` | 为等待组 wg 添加 delta 个计数 | `wg` (ref WaitGroup) - 等待组引用；`delta` (int) - 增加的计数值 | 无 |
| `waitgroupDone` | `waitgroupDone(wg: ref WaitGroup) -> void` | 为等待组 wg 的计数减 1 | `wg` (ref WaitGroup) - 等待组引用 | 无 |
| `waitgroupWait` | `waitgroupWait(wg: ref WaitGroup) -> void` | 阻塞直到等待组 wg 的计数为 0 | `wg` (ref WaitGroup) - 等待组引用 | 无 |
| `onceDo` | `onceDo(o: ref Once) -> void` | 确保只执行一次，适用于单例初始化 | `o` (ref Once) - Once 控制引用 | 无 |

---

### 2.11 std.time —— 时间处理

源文件：`axc/std/time.ax`（C 运行时：`axc/rtc/time/axrt_time.c`，声明见 `axc/rtc/axrt.h`）

> 注 1：`time` 是 axlang 的内建具名类型（C 层 `int64_t`，值为 Unix 毫秒时间戳），与 `int` 在 ax 类型系统中不做隐式转换，且 ax 无显式 cast 语法；需要与 `int` 交互时使用 `unixMillis(t)` / `nowMs()`。
> 注 2：**时区约定**——`date()`、`utcParts()`、`formatTimeUTC()`、`toStringUTC()` 为 UTC；`dateLocal()`、`parts()`、`formatTime()`、`toString()`、`isoString()` 为**本地时区**（含夏令时偏移）。`parseTime` 布局含 `%z` 时按显式偏移、否则按本地时区解释。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `nowMs` | `nowMs() -> int` | 返回当前时间的 Unix 毫秒时间戳 | 无 | `int` - 当前毫秒时间戳 |
| `now` | `now() -> time` | 返回当前 time 值（即 `unixMilli(nowMs())`） | 无 | `time` - 当前时间 |
| `sleep` | `sleep(ms: int) -> void` | 休眠指定毫秒数（C 原语 `ax_time_sleep`，`ms <= 0` 立即返回） | `ms` (int) - 休眠毫秒数 | 无 |
| `unix` | `unix(sec: int, nsec: int) -> time` | 由秒 + 纳秒构造；纳秒按向下取整归一（支持负纳秒与纳秒溢出到秒） | `sec` (int) - Unix 秒；`nsec` (int) - 纳秒 | `time` - 构造的时间值 |
| `unixMilli` | `unixMilli(ms: int) -> time` | 由毫秒时间戳构造 | `ms` (int) - 毫秒时间戳 | `time` - 构造的时间值 |
| `fromUnixMs` | `fromUnixMs(ms: int) -> time` | 同 `unixMilli`（兼容别名） | `ms` (int) - 毫秒时间戳 | `time` - 构造的时间值 |
| `unixMicro` | `unixMicro(us: int) -> time` | 由微秒时间戳构造（向负无穷取整到毫秒） | `us` (int) - 微秒时间戳 | `time` - 构造的时间值 |
| `unixNano` | `unixNano(nsec: int) -> time` | 由纳秒时间戳构造（向负无穷取整到毫秒） | `nsec` (int) - 纳秒时间戳 | `time` - 构造的时间值 |
| `since` | `since(t: time) -> int` | `t` 到现在经过的毫秒数（`t` 在未来为负） | `t` (time) - 起始时间 | `int` - 毫秒差 |
| `date` | `date(year: int, month: int, day: int, hour: int, min: int, sec: int, nsec: int) -> time` | 按 **UTC** 由日期时间分量构造；越界字段自动归一化（如 13 月→次年 1 月），O(1) 纯算术，支持任意年份（含 1601/1500 等 1970 年前） | `year`/`month`/`day`/`hour`/`min`/`sec`/`nsec` (int) | `time` - 构造的时间值 |
| `dateLocal` | `dateLocal(year: int, month: int, day: int, hour: int, min: int, sec: int, nsec: int) -> time` | 按**本地时区**构造（POSIX `mktime` 语义，Windows 走 `TzSpecificLocalTimeToSystemTime`，自动夏令时；字段越界先归一化） | 同上 | `time` - 构造的时间值 |
| `until` | `until(t: time) -> int` | 现在到 `t` 还有多少毫秒（`t` 在过去为负） | `t` (time) - 目标时间 | `int` - 毫秒差 |
| `round` | `round(t: time, d: int) -> time` | 四舍五入到 `d` 毫秒的最近整数倍（半数远离零，正负对称）；`d <= 0` 返回 `t` | `t` (time)；`d` (int) - 间隔毫秒 | `time` - 舍入后的时间 |
| `truncate` | `truncate(t: time, d: int) -> time` | 向零截断到 `d` 毫秒的整数倍；`d <= 0` 返回 `t` | `t` (time)；`d` (int) - 间隔毫秒 | `time` - 截断后的时间 |
| `unixSeconds` | `unixSeconds(t: time) -> int` | 取 Unix 秒（向下取整，负时间正确） | `t` (time) | `int` - Unix 秒 |
| `unixMillis` | `unixMillis(t: time) -> int` | 取 Unix 毫秒（即 `time` 的底层值） | `t` (time) | `int` - Unix 毫秒 |
| `unixMicros` | `unixMicros(t: time) -> int` | 取 Unix 微秒 | `t` (time) | `int` - Unix 微秒 |
| `unixNanos` | `unixNanos(t: time) -> int` | 取 Unix 纳秒 | `t` (time) | `int` - Unix 纳秒 |
| `parts` | `parts(t: time) -> int[]` | 按**本地时区**拆解日期时间分量 | `t` (time) | `int[]` 10 项：`[0]`年 `[1]`月(1-12) `[2]`日 `[3]`时 `[4]`分 `[5]`秒 `[6]`毫秒(0-999) `[7]`星期(0=周日) `[8]`年内第几天(0 起) `[9]`时区偏移秒（本地=UTC+偏移） |
| `utcParts` | `utcParts(t: time) -> int[]` | 按 **UTC** 拆解日期时间分量（纯算术，支持负时间戳与任意年份） | `t` (time) | `int[]` 10 项，布局同 `parts`，其中 `[9]` 恒为 0 |
| `formatTime` | `formatTime(t: time, layout: string) -> string` | 按布局格式化（**本地时区**）；`layout` 为空串等价 `"%Y-%m-%d %H:%M:%S"` | `t` (time)；`layout` (string) - 格式布局 | `string` - 格式化结果 |
| `formatTimeUTC` | `formatTimeUTC(t: time, layout: string) -> string` | 按布局格式化（**UTC**），其余同 `formatTime` | `t` (time)；`layout` (string) | `string` - 格式化结果 |
| `toString` | `toString(ms: int) -> string` | 毫秒时间戳按**本地时区**格式化为 `YYYY-MM-DD HH:MM:SS` | `ms` (int) - Unix 毫秒时间戳 | `string` - 时间字符串 |
| `toStringUTC` | `toStringUTC(t: time) -> string` | 按 UTC 格式化为 `YYYY-MM-DD HH:MM:SS` | `t` (time) | `string` - 时间字符串 |
| `isoString` | `isoString(t: time) -> string` | 本地时区 RFC3339 毫秒格式：`YYYY-MM-DDTHH:MM:SS.mmm+HH:MM`（负偏移带 `-`） | `t` (time) | `string` - ISO 8601 字符串 |
| `parseTime` | `parseTime(s: string, layout: string) -> result<time>` | 按布局解析日期时间，**必须消费完全部输入**；成功 `ok(time)`，失败 `throw "..."` 自动包装为 `error.Invalid`（消息含具体原因，可用 `try/catch` 捕获） | `s` (string) - 待解析文本；`layout` (string) - 格式布局 | `result<time>` - 成功为 `ok(time)`，失败为 `error.Invalid` |
| `isLeapYear` | `isLeapYear(year: int) -> bool` | 公历闰年判断（能被 4 整除且不能被 100 整除，或能被 400 整除） | `year` (int) | `bool` - 是否闰年 |
| `daysInMonth` | `daysInMonth(year: int, month: int) -> int` | 指定年月的天数；`month` 不在 1..12 时返回 0 | `year` (int)；`month` (int) - 1-12 | `int` - 天数，非法月份返回 0 |
| `formatDuration` | `formatDuration(ms: int) -> string` | Go 风格时长格式化：`0s`、`500ms`、`1.5s`、`1.234s`、`1m0s`、`1m30.061s`、`1h1m1s`、`-1.5s`（≥1s 输出小时/分/秒，毫秒保留最多 3 位小数并去尾零；≥25h 输出总小时数如 `25h1m1s`） | `ms` (int) - 毫秒数（可为负） | `string` - 时长字符串 |

**格式指令（`formatTime` / `formatTimeUTC` / `parseTime` 共用布局语法）**

| 指令 | 含义 | 指令 | 含义 |
|------|------|------|------|
| `%Y` | 四位年（负年带 `-`） | `%y` | 两位年（`year % 100` 补零） |
| `%m` | 月 01-12 | `%d` | 日 01-31 |
| `%e` | 日，空格补位（` 5`） | `%H` | 时 00-23 |
| `%I` | 12 小时制 01-12 | `%M` | 分 00-59 |
| `%S` | 秒 00-59 | `%f` | 毫秒 000-999（解析时接受 1..9 位小数并截断到毫秒） |
| `%p` | AM/PM（大小写不敏感解析） | `%a` / `%A` | 星期缩写 `Sun` / 全称 `Sunday` |
| `%b` / `%B` | 月缩写 `Jan` / 全称 `January` | `%j` | 年内第几天 001-366 |
| `%w` | 星期 0-6（0=周日） | `%u` | ISO 星期 1-7（1=周一，7=周日） |
| `%z` | 时区偏移 `+HHMM`（格式化恒带符号；解析接受 `Z`/`+HHMM`/`+HH:MM`） | `%s` | Unix 秒（有符号 1..12 位；解析时忽略其他日期字段） |
| `%n` / `%t` | 换行 / 制表符 | `%%` | 字面量 `%` |
| `%F` | 组合展开 `%Y-%m-%d` | `%T` / `%R` / `%D` | 组合展开 `%H:%M:%S` / `%H:%M` / `%m/%d/%y` |

**`parseTime` 解析规则**

- 数字段允许少于布局位数（如 `%m` 可匹配 `5`，`readDigits` 1..2 位），但初始默认值保持 `1970-01-01 00:00:00.000`，未出现的字段取默认值；
- 布局中的空白字符匹配输入中 **0 个或多个**空白，便于容错；
- `%y`：`< 70` 记为 `2000 + y`，否则 `1900 + y`；
- `%I` 12 小时制需配合 `%p`（`12 AM` → 0 时，`12 PM` → 12 时）；`%S` 接受闰秒 `60` 并钳到 `59`；
- `%z` 的偏移直接参与计算（不做本地时区偏移），无 `%z` 时按本地时区解释；`%s` 直接取 `epochSec * 1000 + millis`；
- 解析末尾校验：月份 1..12、`day <= daysInMonth(year, month)`、时 0..23、分/秒 0..59、未知指令、空小数、多余输入均判失败返回 `[]`。

**实现要点**

- 纯 ax 部分：全部格式化与解析逻辑（布局展开、指令分派、月名/星期名查表、数字读取、空格与名称跳过）均为 ax 代码，字符串拼接统一用 `string[]` 缓冲 + `std.string.join`（线性），无循环内 `+` 拼接；内部辅助函数（`floorDiv/padZero/padSpace/weekdayShort/weekdayFull/monthShort/monthFull/formatZone/expandLayout/formatDirective/formatCore/readDigits/skipSpacesAt/readMonthName/skipWeekdayName` 共 15 个）使用 `/** ... */` 文档注释与 `ref` 借用形参（`readDigits`/`skipSpacesAt`/`readMonthName`/`skipWeekdayName` 以 `ref string`/`ref int` 避免复制与所有权转移）。
- C 运行时部分（`axrt_time.c`，纯标准 C11）：民用历 ⇄ 天数采用 Howard Hinnant 算法（`ax_time_days_from_civil` / `ax_time_civil_from_days`），O(1) 且对任意年份、负时间戳精确；`ax_time_parts(ms, utc)` 返回 10 项 `int64[]`；`ax_time_make(..., local)` 在 UTC 分支做纯算术 + 越界归一化，本地分支 POSIX 用 `mktime`（`tm_isdst = -1`）、Windows 先纯算术归一化再 `TzSpecificLocalTimeToSystemTime`（解决 MS CRT `mktime` 对 1970 年前返回 -1 的问题）；另含 `ax_time_format`（`strftime` + 128→65536 动态扩容缓冲，避免长格式截断）、`ax_time_round/truncate/after/before/equal/compare/sub/add/from_unix*/to_unix*` 等。
- `parseTime` 返回 `result<time>`：失败路径统一 `throw "parseTime: ..."`（自动包装为 `error.Invalid`，消息含具体原因，如 `parseTime: %m 月份无效（需 1-12）`）；调用方可在 `try { time t = std.time.parseTime(...) } catch error.Invalid e { ... }` 中隐式解包，或在返回 `result<T>` 的函数内用后缀 `try` 传播错误（`time t = std.time.parseTime(...) try`）。跨模块 `result<T>` 的 C 前向声明依赖编译器修复（`rust/src/backend/codegen_expr.rs` 的 `gen_stdlib_func_call` 改为按 `funcs[f].ret` 生成 extern 返回类型），此前按节点槽类型生成会在隐式展开场景退化为 `int64_t`。

---

### 2.12 std.bytes —— 字节数组操作

源文件：`axc/std/bytes.ax`

> 2026-12-24 重写：新增内部辅助 `sliceBytes(s, from, to)` 统一单次 `resize` + 直写拷贝；`join` 参数由 `bytes[][]` 修正为 `bytes[]`（与 `bytes = uint8[]` 一致），预计算总长一次 `resize`；`split` 支持空分隔符与末尾空段（Go bytes.Split 语义）。

内部辅助函数：

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `sliceBytes` | `sliceBytes(s: bytes, from: int, to: int) -> bytes` | 按 [from, to) 拷贝字节序列，单次 resize + 直写 | `s` (bytes) - 源字节序列；`from` (int) - 起始索引；`to` (int) - 结束索引（不含） | `bytes` - 子字节序列 |

模块级函数：

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `contains` | `contains(s: bytes, sub: bytes) -> bool` | 判断字节序列 s 是否包含子序列 sub | `s` (bytes) - 字节序列；`sub` (bytes) - 子序列 | `bool` - true 表示包含，false 表示不包含 |
| `equal` | `equal(a: bytes, b: bytes) -> bool` | 判断两个字节序列是否相等 | `a` (bytes) - 第一个字节序列；`b` (bytes) - 第二个字节序列 | `bool` - true 表示相等，false 表示不相等 |
| `compare` | `compare(a: bytes, b: bytes) -> int` | 按字典序比较两个字节序列（对标 Go bytes.Compare） | `a` (bytes), `b` (bytes) - 待比较的字节序列 | `int` - -1/0/1 表示小于/等于/大于 |
| `index` | `index(s: bytes, sub: bytes) -> int` | 返回子序列 sub 在 s 中首次出现的索引 | `s` (bytes) - 字节序列；`sub` (bytes) - 子序列 | `int` - 首次出现的索引，未找到返回 -1 |
| `lastIndex` | `lastIndex(s: bytes, sub: bytes) -> int` | 返回子序列 sub 在 s 中最后一次出现的索引 | `s` (bytes) - 字节序列；`sub` (bytes) - 子序列 | `int` - 最后一次出现的索引，未找到返回 -1 |
| `clone` | `clone(s: bytes) -> bytes` | 返回字节序列 s 的独立副本 | `s` (bytes) - 源字节序列 | `bytes` - 与 s 内容相同的新字节序列 |
| `split` | `split(s: bytes, sep: bytes) -> bytes[]` | 按分隔符 sep 分割字节序列 s（保留末尾空段） | `s` (bytes) - 字节序列；`sep` (bytes) - 分隔符 | `bytes[]` - 分割后的片段数组；sep 为空时按单字节切分 |
| `trimSpace` | `trimSpace(s: bytes) -> bytes` | 去除字节序列 s 两端的 ASCII 空白字符 | `s` (bytes) - 待处理的字节序列 | `bytes` - 去除空白后的字节序列 |
| `toUpper` | `toUpper(s: bytes) -> bytes` | 将字节序列 s 转换为大写（仅 ASCII a-z） | `s` (bytes) - 待转换的字节序列 | `bytes` - 大写后的字节序列 |
| `toLower` | `toLower(s: bytes) -> bytes` | 将字节序列 s 转换为小写（仅 ASCII A-Z） | `s` (bytes) - 待转换的字节序列 | `bytes` - 小写后的字节序列 |
| `repeat` | `repeat(s: bytes, count: int) -> bytes` | 将字节序列 s 重复 count 次 | `s` (bytes) - 字节序列；`count` (int) - 重复次数 | `bytes` - 重复后的字节序列 |
| `hasPrefix` | `hasPrefix(s: bytes, prefix: bytes) -> bool` | 判断 s 是否以 prefix 开头 | `s` (bytes) - 字节序列；`prefix` (bytes) - 前缀 | `bool` - true 表示是 |
| `hasSuffix` | `hasSuffix(s: bytes, suffix: bytes) -> bool` | 判断 s 是否以 suffix 结尾 | `s` (bytes) - 字节序列；`suffix` (bytes) - 后缀 | `bool` - true 表示是 |
| `trimPrefix` | `trimPrefix(s: bytes, prefix: bytes) -> bytes` | 去掉前缀 prefix，不匹配则原样返回 | `s` (bytes) - 字节序列；`prefix` (bytes) - 前缀 | `bytes` - 去掉前缀后的字节序列 |
| `trimSuffix` | `trimSuffix(s: bytes, suffix: bytes) -> bytes` | 去掉后缀 suffix，不匹配则原样返回 | `s` (bytes) - 字节序列；`suffix` (bytes) - 后缀 | `bytes` - 去掉后缀后的字节序列 |
| `trimLeft` | `trimLeft(s: bytes, cutset: bytes) -> bytes` | 去掉左侧所有在 cutset 中的字节 | `s` (bytes) - 字节序列；`cutset` (bytes) - 字节集 | `bytes` - 去掉左侧字节后的序列 |
| `trimRight` | `trimRight(s: bytes, cutset: bytes) -> bytes` | 去掉右侧所有在 cutset 中的字节 | `s` (bytes) - 字节序列；`cutset` (bytes) - 字节集 | `bytes` - 去掉右侧字节后的序列 |
| `join` | `join(parts: bytes[], sep: bytes) -> bytes` | 用 sep 连接字节序列数组，预计算总长一次 resize | `parts` (bytes[]) - 字节序列数组；`sep` (bytes) - 分隔符 | `bytes` - 连接后的字节序列 |
| `indexByte` | `indexByte(s: bytes, c: int) -> int` | 返回字节 c 在 s 中首次出现的索引 | `s` (bytes) - 字节序列；`c` (int) - 待查找的字节值 | `int` - 首次出现的索引，未找到返回 -1 |
| `containsByte` | `containsByte(s: bytes, c: int) -> bool` | 判断 s 是否包含字节 c | `s` (bytes) - 字节序列；`c` (int) - 待查找的字节值 | `bool` - true 表示包含 |
| `count` | `count(s: bytes, sub: bytes) -> int` | 返回 sub 在 s 中非重叠出现的次数 | `s` (bytes) - 字节序列；`sub` (bytes) - 子序列 | `int` - 出现次数 |

---

### 2.13 std.bufio —— 缓冲 I/O

源文件：`axc/std/bufio.ax`

> 2026-12-23 重写：统一 `/** ... */` 文档注释与 C 风格显式类型；补全 readAll/readLines/writeLines。缓冲由底层 FILE* 的 stdio 缓冲提供，`ax_file_buf_*` 建立 API 并透传句柄。
> 2026-12-24 重写：extern "C" 块注释改为 // 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `newReader` | `newReader(r: File) -> File` | 为文件 r 创建带缓冲的读取器（对标 Go bufio.NewReader） | `r` (File) - 要包装的文件句柄 | `File` - 带缓冲的读取器句柄 |
| `newWriter` | `newWriter(w: File) -> File` | 为文件 w 创建带缓冲的写入器（对标 Go bufio.NewWriter） | `w` (File) - 要包装的文件句柄 | `File` - 带缓冲的写入器句柄 |
| `scanner` | `scanner(r: File) -> File` | 为文件 r 创建扫描器（对标 Go bufio.NewScanner） | `r` (File) - 要扫描的文件句柄 | `File` - 扫描器句柄 |
| `readLine` | `readLine(f: File) -> string` | 读取一行（不含换行符及行尾 `\r`） | `f` (File) - 文件句柄 | `string` - 一行内容；EOF 或失败返回空串 |
| `readAll` | `readAll(f: File) -> string` | 一次性读取文件 f 的全部剩余内容 | `f` (File) - 文件句柄 | `string` - 剩余全部内容；失败返回空串 |
| `readLines` | `readLines(f: File) -> string[]` | 读取全部内容并按 `\n` 切分为行数组（末尾换行保留空行元素） | `f` (File) - 文件句柄 | `string[]` - 行数组 |
| `write` | `write(f: File, s: string) -> int` | 写入字符串 s | `f` (File) - 文件句柄；`s` (string) - 待写内容 | `int` - 写入字节数，<0 失败 |
| `writeLine` | `writeLine(f: File, s: string) -> int` | 写入字符串 s 并追加 `\n` | `f` (File) - 文件句柄；`s` (string) - 待写内容 | `int` - 写入字节数（含换行），<0 失败 |
| `writeLines` | `writeLines(f: File, lines: string[]) -> int` | 逐行写入数组，每行末尾补 `\n` | `f` (File) - 文件句柄；`lines` (string[]) - 行数组 | `int` - 累计写入字节数；任一行失败返回 -1 |
| `scan` | `scan(f: File) -> string` | 扫描读取一行（对标 Go bufio.Scanner.Scan()+Text()） | `f` (File) - 文件句柄 | `string` - 一行内容；EOF 返回空串 |
| `close` | `close(f: File) -> void` | 关闭文件句柄 | `f` (File) - 文件句柄 | 无 |

---

### 2.13.1 std.chan —— 通道原语

源文件：`axc/std/chan.ax`

> 对标 Go chan。ax 层通过 extern "C" 声明 ax_channel_* C 原语，ax 层仅做包装。Channel 类型为 axlang 内建句柄类型，零初始化后需先调用 init 方可使用。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，大段说明块改为 /** ... */ 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `channelInit` | `channelInit(ch: ref Channel, cap: int) -> void` | 初始化通道并分配容量为 cap 的环形缓冲（cap=0 为无缓冲 rendezvous 通道） | `ch` (ref Channel) - 通道引用；`cap` (int) - 容量（>=0） | 无 |
| `channelDestroy` | `channelDestroy(ch: ref Channel) -> void` | 释放通道缓冲与平台原语（幂等） | `ch` (ref Channel) - 通道引用 | 无 |
| `channelSend` | `channelSend(ch: ref Channel, v: int) -> bool` | 向通道发送值；缓冲满时阻塞 | `ch` (ref Channel) - 通道引用；`v` (int) - 发送的标量值 | `bool` - false 表示通道已关闭 |
| `channelTrySend` | `channelTrySend(ch: ref Channel, v: int) -> bool` | 尝试非阻塞发送；缓冲满或已关闭时立即返回 false | `ch` (ref Channel) - 通道引用；`v` (int) - 发送的标量值 | `bool` - true 表示发送成功 |
| `channelReceive` | `channelReceive(ch: ref Channel) -> int` | 从通道接收值；缓冲空且未关闭时阻塞 | `ch` (ref Channel) - 通道引用 | `int` - 接收到的值 |
| `channelTryReceive` | `channelTryReceive(ch: ref Channel, out: ref int) -> bool` | 尝试非阻塞接收；缓冲空时立即返回 false | `ch` (ref Channel) - 通道引用；`out` (ref int) - 接收值写入目标 | `bool` - true 表示接收到值 |
| `channelClose` | `channelClose(ch: ref Channel) -> void` | 关闭通道，唤醒所有等待的发送/接收方 | `ch` (ref Channel) - 通道引用 | 无 |
| `channelClosed` | `channelClosed(ch: ref Channel) -> bool` | 查询通道是否已关闭 | `ch` (ref Channel) - 通道引用 | `bool` - true 表示已关闭 |
| `channelLen` | `channelLen(ch: ref Channel) -> int` | 查询通道当前缓冲的元素个数 | `ch` (ref Channel) - 通道引用 | `int` - 当前元素个数 |
| `channelCap` | `channelCap(ch: ref Channel) -> int` | 查询通道声明的容量（0 表示无缓冲） | `ch` (ref Channel) - 通道引用 | `int` - 声明容量 |

---

### 2.14 std.csv —— CSV 读写

源文件：`axc/std/csv.ax`

> 2026-12-23 重写：RFC 4180 简化子集——记录以 `\n` 分隔并自动去行尾 `\r`（CRLF 兼容）；字段以 `,` 分隔，`"` 开头且 `"` 结尾的字段支持引号内逗号、换行与 `""` 转义；内容以 `\n` 结尾时保留末尾空记录（与 `split("\n")` 语义一致）。写出时字段含 `,`/`"`/`\n`/`\r` 自动加引号并把内部 `"` 双写。全流程只用 C 层线性原语（split/count/replace/join），无逐字符拼接。内部辅助 `unquoteField`/`escapeField` 不对外罗列。
> 2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `parseLine` | `parseLine(line: string) -> string[]` | 解析单条记录文本（含引号内逗号） | `line` (string) - 单条记录文本 | `string[]` - 字段数组 |
| `parseAll` | `parseAll(content: string) -> string[][]` | 解析整段 CSV 文本（支持引号内换行、CRLF） | `content` (string) - CSV 全文 | `string[][]` - 记录数组 |
| `readAll` | `readAll(r: File) -> string[][]` | 读取 CSV 文件 r 的全部记录 | `r` (File) - CSV 文件句柄 | `string[][]` - 二维字符串数组 |
| `formatLine` | `formatLine(record: string[]) -> string` | 将一条记录格式化为 CSV 行文本（按需加引号转义，不含换行） | `record` (string[]) - 记录 | `string` - CSV 行文本 |
| `write` | `write(w: File, record: string[]) -> int` | 将一条记录写入 CSV 文件 w | `w` (File) - CSV 文件句柄；`record` (string[]) - 记录 | `int` - 写入字节数，<0 失败 |
| `writeAll` | `writeAll(w: File, records: string[][]) -> int` | 批量写入多条记录 | `w` (File) - CSV 文件句柄；`records` (string[][]) - 记录数组 | `int` - 累计写入字节数；失败返回 -1 |

---

### 2.15 std.filepath —— 路径操作

源文件：`axc/std/filepath.ax`

> 2026-12-24 重写：join/dir/base/ext/clean/isAbs 委托 `std.path`；split 改用 `lastIndexOf` + 两次单次切片，消除全量 split 与循环拼接。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `rel` | `rel(basepath: string, targpath: string) -> string` | 返回从 basepath 到 targpath 的相对路径 | `basepath` (string) - 基准路径；`targpath` (string) - 目标路径 | `string` - 相对路径字符串 |
| `join` | `join(parts: string[]) -> string` | 将多个路径片段连接为单一路径 | `parts` (string[]) - 路径片段数组 | `string` - 连接后的路径字符串 |
| `dir` | `dir(path: string) -> string` | 返回路径的目录部分 | `path` (string) - 文件路径 | `string` - 目录部分字符串 |
| `base` | `base(path: string) -> string` | 返回路径的文件名部分 | `path` (string) - 文件路径 | `string` - 文件名部分字符串 |
| `ext` | `ext(path: string) -> string` | 返回路径的扩展名（含点） | `path` (string) - 文件路径 | `string` - 扩展名字符串（含点） |
| `split` | `split(path: string) -> string[]` | 将路径分割为目录和文件名两部分 | `path` (string) - 文件路径 | `string[]` - 分割后的字符串数组 |
| `clean` | `clean(path: string) -> string` | 规范化路径，删除冗余的斜杠和 .. 等 | `path` (string) - 待规范化的路径 | `string` - 规范化后的路径字符串 |
| `abs` | `abs(path: string) -> string` | 返回路径的绝对路径形式 | `path` (string) - 待转换的路径 | `string` - 绝对路径字符串 |
| `isAbs` | `isAbs(path: string) -> bool` | 判断路径是否为绝对路径 | `path` (string) - 待判断的路径 | `bool` - true 表示绝对路径 |
| `evalSymlinks` | `evalSymlinks(path: string) -> string` | 解析路径中的符号链接，返回实际路径 | `path` (string) - 待解析的路径 | `string` - 解析后的实际路径字符串 |
| `glob` | `glob(pattern: string) -> string[]` | 根据模式匹配文件 | `pattern` (string) - 文件匹配模式 | `string[]` - 匹配到的路径数组 |
| `walk` | `walk(root: string) -> string[]` | 递归遍历根目录 | `root` (string) - 根目录路径 | `string[]` - 所有文件路径数组 |

---

### 2.16 std.atomic —— 原子操作

源文件：`axc/std/atomic.ax`

> 对标 Go sync/atomic。对 int 变量取地址做原子操作，无需构造对象。ax 层通过 extern "C" 声明 axrt C 原子原语，ax 层仅做包装。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，C 原语签名已为 ax 内建 int，无 int32 漂移。
> 注：对 int 变量取地址做原子操作，无需构造对象。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `addInt` | `addInt(addr: ref int, delta: int) -> int` | 原子地将 delta 加到 *addr，返回加法后的值 | `addr` (ref int) - 目标整数变量的引用；`delta` (int) - 增量 | `int` - 加法后的值 |
| `loadInt` | `loadInt(addr: ref int) -> int` | 原子地读取 *addr 的值 | `addr` (ref int) - 目标整数变量的引用 | `int` - *addr 的当前值 |
| `storeInt` | `storeInt(addr: ref int, val: int) -> void` | 原子地将 val 存入 *addr | `addr` (ref int) - 目标整数变量的引用；`val` (int) - 要存储的值 | 无 |
| `compareAndSwapInt` | `compareAndSwapInt(addr: ref int, old: int, replacement: int) -> bool` | 原子比较并交换，*addr 等于 old 时替换为 replacement | `addr` (ref int) - 目标整数变量的引用；`old` (int) - 期望的旧值；`replacement` (int) - 新值 | `bool` - true 表示交换成功，false 表示失败 |

---

### 2.16.1 std.async —— Future 句柄操作

源文件：`axc/std/async.ax`

> 对标 Go 的 goroutine + channel 模式，以及 Rust 的 std::future::Future。ax 层通过 extern "C" 声明 + unsafe 块调用 axrt C 原语。Future 句柄在 ax 层用 int 表示（与 ax_future_t* 同为指针大小）。2026-12-24 重写统一 `/** ... */` 风格，`int32` 改为 ax 内建 `int`。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `asyncCreate` | `asyncCreate(dataSize: int) -> Future<int>` | 创建一个 Future 句柄，分配指定大小的用户数据区 | `dataSize` (int) - 用户数据区大小（字节） | `Future<int>` - Future 句柄，失败返回 0 |
| `asyncIsDone` | `asyncIsDone(fut: Future<int>) -> bool` | 查询 Future 是否已完成，非阻塞 | `fut` (Future<int>) - Future 句柄 | `bool` - true 表示已完成 |
| `asyncDestroy` | `asyncDestroy(fut: Future<int>) -> void` | 销毁 Future，释放用户数据区与句柄 | `fut` (Future<int>) - Future 句柄 | 无 |
| `asyncPollUntil` | `asyncPollUntil(fut: Future<int>, maxIters: int) -> bool` | 非阻塞轮询，直到 Future 完成或超时（迭代次数上限） | `fut` (Future<int>) - Future 句柄；`maxIters` (int) - 最大轮询次数 | `bool` - true 表示在 maxIters 内完成，false 表示超时 |

---

### 2.16.2 std.future —— Future 结果读取与销毁

源文件：`axc/std/future.ax`

> 对标 Go 的 Future/Promise 模式，以及 Rust 的 std::future::Future。ax 层通过 extern "C" 声明 + unsafe 块调用 axrt C 原语。2026-12-24 重写：`int32` 改为 ax 内建 `int`。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `futureIsDone` | `futureIsDone(fut: Future<int>) -> bool` | 查询 Future 是否已完成，非阻塞 | `fut` (Future<int>) - Future 句柄 | `bool` - true 表示已完成 |
| `futureDestroy` | `futureDestroy(fut: Future<int>) -> void` | 销毁 Future，释放用户数据区与句柄 | `fut` (Future<int>) - Future 句柄 | 无 |
| `futureResult` | `futureResult(fut: Future<int>) -> int` | 阻塞等待 Future 完成并读取 int64_t 结果 | `fut` (Future<int>) - Future 句柄 | `int` - Future 存储的 int64_t 结果，若未设置结果则返回 0 |

---

### 2.17 std.alloc —— 自定义分配器（B4）

源文件：`axc/std/alloc.ax`

> 把全局 `ax_alloc/ax_calloc/ax_free` 的底层从 malloc/free 整体切换为静态 bump 池。
> 适合嵌入式固定内存 / 帧循环批量回收场景：use 后池内分配零 malloc，reset 一次性 O(1) 归还。
> 此外提供 per-container arena（arena_create/alloc/free/arr_alloc/adopt/map_alloc/map_idx_alloc/map_put），
> 适合“批量分配、统一释放”的场景，避免碎片化 free。
> C 层另有 `ax_alloc_set_backend`（自定义三回调）与 `ax_bump_use`（用户自备缓冲区，纯嵌入式无 malloc 场景）。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `use` | `use(size: int) -> void` | 建立全局 bump 静态池并切换分配后端（池内存由运行时一次性 malloc） | `size` (int) - 池大小（字节） | 无 |
| `reset` | `reset() -> void` | 一次性归还全局池全部分配（O(1)，bump 下单次 free 为空操作，必须靠 reset 整体归还） | 无 | 无 |
| `release` | `release() -> void` | 恢复默认 malloc/free 后端（池内存不随 release 释放，池上对象仍有效） | 无 | 无 |
| `arena_create` | `arena_create() -> Arena` | 创建 per-container arena 句柄 | 无 | `Arena` - 新建的 arena 句柄 |
| `arena_alloc` | `arena_alloc(ar: Arena, size: int) -> Arena` | 在 arena 内按 bump 指针分配 size 字节（8 字节对齐） | `ar` (Arena) - arena 句柄；`size` (int) - 分配字节数 | `Arena` - 分配到的内存指针 |
| `arena_free` | `arena_free(ar: Arena) -> void` | 释放 arena 内全部分配并释放 arena 自身 | `ar` (Arena) - arena 句柄 | 无 |
| `arena_arr_alloc` | `arena_arr_alloc(ar: Arena, cap: int, esz: int) -> Arena` | 在 arena 内分配 cap 个元素、每元素 esz 字节的连续缓冲区 | `ar` (Arena) - arena 句柄；`cap` (int) - 元素个数；`esz` (int) - 单元素字节数 | `Arena` - 分配到的缓冲区指针 |
| `arena_adopt` | `arena_adopt(ar: Arena, p: Arena) -> Arena` | 把外部内存块 p 收养到 arena，随 arena_free 一次性回收 | `ar` (Arena) - arena 句柄；`p` (Arena) - 待收养的内存指针 | `Arena` - 返回被收养的指针 p |
| `arena_map_alloc` | `arena_map_alloc(ar: Arena, cap: int) -> Arena` | 在 arena 内分配 map entries 缓冲区（cap 个条目） | `ar` (Arena) - arena 句柄；`cap` (int) - 条目容量 | `Arena` - 分配到的 entries 缓冲区指针 |
| `arena_map_idx_alloc` | `arena_map_idx_alloc(ar: Arena, cap: int) -> int*` | 在 arena 内分配 map 开放寻址 idx 缓冲区（cap 个 int32） | `ar` (Arena) - arena 句柄；`cap` (int) - 索引容量 | `int*` - 分配到的 idx 缓冲区指针 |
| `arena_map_put` | `arena_map_put(ar: Arena, m: Arena, k: Arena, v: Arena) -> void` | 把 key/value 放入 arena 内并关联到 map 容器 | `ar` (Arena) - arena 句柄；`m` (Arena) - map 底层存储；`k` (Arena) - key 指针；`v` (Arena) - value 指针 | 无 |

语义约束：

- use() 是进程级状态，应在程序初始化期调用一次，运行期不更换；
- 池耗尽时分配触发 R100（OOM），不会退回 malloc；
- bump 池下单次 free 为空操作（内存按池整体归还），必须靠 reset() 回收；
- release() 后作用域退出时自动 drop 持有的池上对象安全（释放路径按池区间识别并跳过 free）；
- `--track-mem` 泄漏扫描会把池内存与池上未 reset 的分配如实报告为泄漏（预期行为，池随进程退出回收）。

示例：见 `tests/run/alloc_test.ax`。

---

### 2.18 std.net.url —— URL 解析、组装与百分号编码

源文件：`axc/std/net/url.ax`

> 对标 Go net/url，**纯 ax 实现**（无 `extern "C"`、无 `unsafe`），仅依赖 string 内建方法、`string.fromCodepoint`、`std.string.join`、`std.path.clean`。
> 约定：所有索引为码点索引；百分号编码按 UTF-8 字节输出 `%HH`（大写）；百分号解码可跨 `%HH` 重组多字节 UTF-8，未闭合的 `%` 保留字面量、非法 UTF-8 字节序列替换为 U+FFFD 且不抛异常。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `splitUrl` | `splitUrl(url: string) -> string[]` | 把 URL 拆为 7 个原始分量（不解码） | `url` (string) - 待解析 URL | `string[]` - `[scheme, user, host, port, path, query, fragment]`：scheme 小写（无则 ""）；user 为 `user[:pass]` 原文；host 不含端口且 IPv6 去方括号；port 缺省 ""；path/query/fragment 为原始文本。支持 `scheme://user@host:port/path?q#f`、`//host/path`、`scheme:opaque`、纯路径 |
| `parseUrl` | `parseUrl(url: string) -> string[]` | 解析 URL 为简化三元组（兼容旧 API） | `url` (string) - 目标 URL | `string[]` - `[host, portStr, path]`；port 缺省按 scheme 推断（http/ws→80、https/wss→443、ftp→21、其它→80）；path 无路径为 "/"，查询串与片段以 `?query`/`#fragment` 附在 path 尾部 |
| `buildUrl` | `buildUrl(scheme: string, user: string, host: string, port: string, path: string, query: string, fragment: string) -> string` | 把 7 个分量组装为 URL（splitUrl 逆操作，不编码） | 7 个分量，缺失传 ""；IPv6 host 可传不带方括号的 `::1` | `string` - 组装后的 URL |
| `resolveUrl` | `resolveUrl(base: string, rel: string) -> string` | 以 base 解析相对引用 rel，返回绝对 URL（对标 Go ResolveReference 常用语义） | `base` (string) - 基准 URL；`rel` (string) - 相对/绝对引用 | `string` - 解析结果：rel 自带 scheme 原样返回；`//host` 沿用 base scheme；相对路径与 base 目录合并后 clean（保留尾斜杠）；仅查询/片段时沿用 base 路径与查询 |
| `urlEncode` | `urlEncode(s: string) -> string` | 全量百分号编码（空格→`%20`） | `s` (string) - 待编码字符串 | `string` - 仅保留 unreserved（字母/数字/`-` `.` `_` `~`），其余按 UTF-8 字节输出 `%HH` |
| `urlDecode` | `urlDecode(s: string) -> string` | 百分号解码（表单语义：`+`→空格） | `s` (string) - 待解码字符串 | `string` - 解码结果（等价 queryUnescape） |
| `queryEscape` | `queryEscape(s: string) -> string` | 查询串分量编码（对标 Go QueryEscape：空格→`+`） | `s` (string) - 待编码字符串 | `string` - 编码后的字符串 |
| `queryUnescape` | `queryUnescape(s: string) -> string` | 查询串分量解码（`+`→空格，`%HH` 还原） | `s` (string) - 待解码字符串 | `string` - 解码后的字符串 |
| `pathEscape` | `pathEscape(s: string) -> string` | 路径段编码（对标 Go PathEscape：`/` `?` `#` 等编码，空格→`%20`） | `s` (string) - 单个路径段 | `string` - 保留 unreserved 与 `!$&'()*+,;=:@`，其余 `%HH` |
| `pathUnescape` | `pathUnescape(s: string) -> string` | 路径段解码（`+` 保留为字面量） | `s` (string) - 待解码路径段 | `string` - 解码后的字符串 |
| `parseQuery` | `parseQuery(raw: string) -> string[]` | 解析查询串为扁平键值对（键值均解码，`+`→空格） | `raw` (string) - 查询串（可带前导 `?`） | `string[]` - 扁平 `[k0, v0, k1, v1, ...]`；空段跳过；无 `=` 的段值为 ""；重复键按序保留；空查询串返回空数组 |
| `queryGet` | `queryGet(raw: string, key: string) -> string` | 取查询串中指定键的第一个值（对标 Go url.Values.Get） | `raw` (string) - 查询串；`key` (string) - 键名（未编码原文） | `string` - 解码后的值；不存在返回 "" |
| `encodeQuery` | `encodeQuery(pairs: string[]) -> string` | 把扁平键值对编码为查询串（`&` 与 `=` 连接） | `pairs` (string[]) - 扁平 `[k0, v0, ...]`（未编码原文） | `string` - 编码后的查询串（不含 `?`）；空数组返回 ""；奇数个元素末键值按 "" 处理 |

**实现要点（2026-12-24 重写）**：旧 `parseUrl` 仅按 `://` 与 `/` 硬切分（不剥离 userinfo/查询串/片段、不支持 IPv6）；旧 `urlEncode` 按单个码点取模编码（非 ASCII 字符结果错误）且循环内逐字符拼接 O(n²)。现改为：连续保留字符按区间一次 `mid` 切片、编码片段先入 `string[]` 再 `std.string.join`；解码先还原字节到 `int[]` 再按 UTF-8 重组码点；注意 ax 中 string 赋值是移动语义（`rest = url` 会置空形参），需用 `url.mid(0, n)` 显式复制。

---

### 2.19 std.flag —— 命令行标志解析

源文件：`axc/std/flag.ax`

> 对标 Go flag。在 ax 层实现标志注册表和命令行参数解析逻辑，命令行参数通过 `import std.os` 获取（`std.os.args()` 返回 argv[1..]）。纯 ax 实现，无 extern "C"，无 unsafe，无需在编译器 Rust 源码中注册。
> 模块级常量使用 const（不带类型）；唯一模块级数组 flagStore 置于文件末尾。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `defineBool` | `defineBool(name: string, def_val: int, usage: string) -> int` | 注册一个 bool 类型命令行标志 | `name` (string) - 标志名；`def_val` (int) - 默认值（1=true, 0=false）；`usage` (string) - 用法说明 | `int` - 0 表示注册成功，非 0 表示失败（如重复注册或超出上限） |
| `defineInt` | `defineInt(name: string, def_val: int, usage: string) -> int` | 注册一个 int 类型命令行标志 | `name` (string) - 标志名；`def_val` (int) - 默认值；`usage` (string) - 用法说明 | `int` - 0 表示注册成功，非 0 表示失败 |
| `defineString` | `defineString(name: string, def_val: string, usage: string) -> int` | 注册一个 string 类型命令行标志 | `name` (string) - 标志名；`def_val` (string) - 默认值；`usage` (string) - 用法说明 | `int` - 0 表示注册成功，非 0 表示失败 |
| `parse` | `parse() -> int` | 解析命令行参数，设置已注册标志的值；支持 `-name=value` 和 `-name value` 两种形式 | 无 | `int` - 0 表示解析成功，非 0 表示解析失败（如未知标志或缺少值） |
| `getBool` | `getBool(name: string) -> int` | 获取已注册 bool 标志的当前值 | `name` (string) - 标志名 | `int` - 标志的当前 bool 值（1=true, 0=false） |
| `getInt` | `getInt(name: string) -> int` | 获取已注册 int 标志的当前值 | `name` (string) - 标志名 | `int` - 标志的当前 int 值 |
| `getString` | `getString(name: string) -> string` | 获取已注册 string 标志的当前值 | `name` (string) - 标志名 | `string` - 标志的当前 string 值 |
| `nFlag` | `nFlag() -> int` | 返回已通过命令行设置的标志数量 | 无 | `int` - 已设置的标志数量 |
| `arg` | `arg(i: int) -> string` | 返回第 i 个非标志位置参数 | `i` (int) - 位置参数索引（从 0 开始） | `string` - 位置参数值，索引越界返回空字符串 |
| `nArg` | `nArg() -> int` | 返回非标志位置参数的数量 | 无 | `int` - 位置参数数量 |
| `args` | `args() -> string[]` | 返回所有非标志位置参数 | 无 | `string[]` - 所有位置参数 |
| `cleanup` | `cleanup() -> void` | 释放 flag 模块所有全局注册表占用的内存（字符串元素与数组缓冲区） | 无 | 无 |
| `usage` | `usage() -> string` | 返回所有已注册标志的帮助文本，每行 "-name (default value)" | 无 | `string` - 帮助文本，调用方可自行打印 |

---

### 2.20 std.env —— 环境变量增值

源文件：`axc/std/env.ax`

> 与用户库一样，由 ax 编译器直接解析，生成对应的 C 源码供 gcc 编译。对标 Go os 环境变量增值功能。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用，不引入 ax 编译器内建能力。2026-12-24 重写：extern "C" 块注释统一为 // 风格，`int32` 改为 ax 内建 `int`。
> 注：`std.os` 已提供 `getenv`/`setenv`/`unsetenv`/`environ` 基础环境变量操作，`std.env` 互补提供展开、清除、存在性判断、全部枚举等增值功能。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `expand` | `expand(s: string) -> string` | 展开字符串中的环境变量引用（$VAR 或 ${VAR}，对标 Go os.ExpandEnv） | `s` (string) - 待展开的字符串 | `string` - 展开后的字符串；未设置的变量展开为空字符串 |
| `clearenv` | `clearenv() -> int` | 清除所有环境变量（对标 Go os.Clearenv） | 无 | `int` - 0 表示成功，非 0 表示失败 |
| `exists` | `exists(key: string) -> int` | 判断环境变量是否存在 | `key` (string) - 环境变量名 | `int` - 1 表示存在，0 表示不存在 |
| `all` | `all() -> string[]` | 返回所有环境变量 "KEY=VALUE" 数组（对标 Go os.Environ） | 无 | `string[]` - 所有环境变量，每项为 "KEY=VALUE" |

---

### 2.21 std.log —— 日志输出

源文件：`axc/std/log.ax`

> 对标 Go log / C stdio 日志输出。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用；2026-12-24 重写统一 `/** ... */` 风格，修正源文件路径，`setFlags` 参数 `int32` 改为 ax 内建 `int`。

日志级别标志位（与 C 层 axrt 保持一致）：

| 常量 | 值 | 说明 |
|------|-----|------|
| `Ldate` | 1 | 日期：2026-01-02 |
| `Ltime` | 2 | 时间：15:04:05 |
| `Lmicroseconds` | 4 | 微秒分辨率 |
| `Llongfile` | 8 | 完整文件路径和行号 |
| `Lshortfile` | 16 | 最终文件元素和行号 |
| `LUTC` | 32 | 使用 UTC 时区 |
| `LstdFlags` | `Ldate \| Ltime` | 默认标志：日期+时间 |

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `print` | `print(s: string) -> void` | 向标准错误输出日志，不换行 | `s` (string) - 待输出的日志消息 | 无 |
| `println` | `println(s: string) -> void` | 向标准错误输出日志，换行 | `s` (string) - 待输出的日志消息 | 无 |
| `printf` | `printf(format: string, s: string) -> void` | 按格式化字符串输出日志，不换行 | `format` (string) - 格式化模板；`s` (string) - 参数值（当前仅支持单字符串参数） | 无 |
| `fatal` | `fatal(s: string) -> void` | 输出致命错误日志后调用 exit(1) 终止程序 | `s` (string) - 致命错误消息 | 无 |
| `fatalf` | `fatalf(format: string, s: string) -> void` | 按格式化字符串输出致命错误日志后终止程序 | `format` (string) - 格式化模板；`s` (string) - 参数值 | 无 |
| `panic` | `panic(s: string) -> void` | 输出恐慌日志后调用 abort() 终止程序 | `s` (string) - 恐慌消息 | 无 |
| `panicf` | `panicf(format: string, s: string) -> void` | 按格式化字符串输出恐慌日志后终止程序 | `format` (string) - 格式化模板；`s` (string) - 参数值 | 无 |
| `setPrefix` | `setPrefix(prefix: string) -> void` | 设置日志输出的前缀字符串 | `prefix` (string) - 日志前缀 | 无 |
| `setFlags` | `setFlags(flags: int) -> void` | 设置日志输出标志位（Ldate/Ltime/Lmicroseconds 等的组合） | `flags` (int) - 标志位组合 | 无 |
| `setOutput` | `setOutput(path: string) -> void` | 将日志输出重定向到指定文件路径 | `path` (string) - 目标文件路径 | 无 |

---

### 2.22 std.signal —— 信号处理

源文件：`axc/std/signal.ax`

> 对标 Go os/signal，以及 C signal.h 信号处理。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用；新增纯 ax 的 signalName() 查表函数。2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

标准信号常量（对标 C signal.h / Go os/signal）：

| 常量 | 值 | 说明 |
|------|-----|------|
| SIGHUP | 1 | 终端挂起 |
| SIGINT | 2 | 终端中断（Ctrl+C） |
| SIGQUIT | 3 | 终端退出（Ctrl+\） |
| SIGILL | 4 | 非法指令 |
| SIGTRAP | 5 | 跟踪陷阱 |
| SIGABRT | 6 | 进程异常终止 |
| SIGBUS | 7 | 总线错误 |
| SIGFPE | 8 | 浮点异常 |
| SIGKILL | 9 | 强制终止 |
| SIGUSR1 | 10 | 用户定义信号 1 |
| SIGSEGV | 11 | 段错误 |
| SIGUSR2 | 12 | 用户定义信号 2 |
| SIGPIPE | 13 | 破碎的管道 |
| SIGALRM | 14 | 定时器超时 |
| SIGTERM | 15 | 终止请求 |
| SIGCHLD | 17 | 子进程状态改变 |
| SIGCONT | 18 | 继续执行 |
| SIGSTOP | 19 | 停止执行 |
| SIGTSTP | 20 | 终端停止 |
| SIGTTIN | 21 | 后台进程读取终端 |
| SIGTTOU | 22 | 后台进程写入终端 |
| SIGURG | 23 | 紧急数据 |
| SIGXCPU | 24 | CPU 时间超限 |
| SIGXFSZ | 25 | 文件大小超限 |

信号处理句柄常量：`SIG_DFL = 0`（默认处理），`SIG_IGN = 1`（忽略信号）。

sigprocmask 操作方式：`SIG_BLOCK = 0`（阻塞信号），`SIG_UNBLOCK = 1`（解除阻塞），`SIG_SETMASK = 2`（设置掩码）。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `signal` | `signal(signum: int, handler: int) -> int` | 为指定信号设置处理句柄（SIG_DFL 或 SIG_IGN） | `signum` (int) - 信号编号；`handler` (int) - 处理句柄（SIG_DFL/SIG_IGN） | `int` - 0 表示成功，非 0 表示失败 |
| `ignore` | `ignore(signum: int) -> int` | 忽略指定信号 | `signum` (int) - 信号编号 | `int` - 0 表示成功，非 0 表示失败 |
| `reset` | `reset(signum: int) -> int` | 将指定信号恢复为默认处理行为 | `signum` (int) - 信号编号 | `int` - 0 表示成功，非 0 表示失败 |
| `raise` | `raise(signum: int) -> int` | 向当前进程发送指定信号 | `signum` (int) - 信号编号 | `int` - 0 表示成功，非 0 表示失败 |
| `kill` | `kill(pid: int, signum: int) -> int` | 向指定 PID 的进程发送信号 | `pid` (int) - 目标进程 ID；`signum` (int) - 信号编号 | `int` - 0 表示成功，非 0 表示失败 |
| `sigprocmask` | `sigprocmask(how: int, set: int[], old_set: int[]) -> int` | 检查或修改当前线程的信号掩码 | `how` (int) - 操作方式（SIG_BLOCK/SIG_UNBLOCK/SIG_SETMASK）；`set` (int[]) - 新掩码集合；`old_set` (int[]) - 输出旧掩码集合 | `int` - 0 表示成功，非 0 表示失败 |
| `signalName` | `signalName(signum: int) -> string` | 根据信号编号返回信号名称字符串（纯 ax 查表） | `signum` (int) - 信号编号 | `string` - 信号名称（如 "SIGINT"），未知编号返回 "SIGUNKNOWN" |

---

### 2.23 std.slices —— 切片操作

源文件：`axc/std/slices.ax`

> 对标 Go slices。本模块为纯 ax 实现，无 extern "C"，无 unsafe，所有函数仅依赖 ax 层的数组方法（len/push/resize/索引）和元素比较，不依赖 axrt C 原语，无需在编译器 Rust 源码中注册。
> int[] 在 ax 层表现为 int[]，C 层对应 ax_arr（元素为 int64_t）。string[] 在 ax 层表现为 string[]，C 层对应 ax_arr（元素为 ax_str）。float[] 在 ax 层表现为 float[]，C 层对应 ax_arr（元素为 double）。
> 本次重写：新建数组一律先 resize 到目标长度再一次直写；insert/deleteRange/slice 对索引与区间做越界钳制（区间统一为半开区间 [from, to)）；补全 lastIndex/count/equal/slice/copy 系列共 10 个函数。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，`int32` 强制转换改为 ax 内建 `int`（`float32(0.0)` 改为 `0.0`）；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `containsInt` | `containsInt(s: int[], x: int) -> bool` | 判断 int[] 是否包含指定值 | `s` (int[]) - 整数数组；`x` (int) - 待查找的值 | `bool` - true 表示包含，false 表示不包含 |
| `containsString` | `containsString(s: string[], x: string) -> bool` | 判断 string[] 是否包含指定值 | `s` (string[]) - 字符串数组；`x` (string) - 待查找的值 | `bool` - true 表示包含，false 表示不包含 |
| `indexInt` | `indexInt(s: int[], x: int) -> int` | 在 int[] 中查找指定值首次出现的下标 | `s` (int[]) - 整数数组；`x` (int) - 待查找的值 | `int` - 找到返回下标，未找到返回 -1 |
| `indexString` | `indexString(s: string[], x: string) -> int` | 在 string[] 中查找指定值首次出现的下标 | `s` (string[]) - 字符串数组；`x` (string) - 待查找的值 | `int` - 找到返回下标，未找到返回 -1 |
| `lastIndexInt` | `lastIndexInt(s: int[], x: int) -> int` | 在 int[] 中查找指定值最后一次出现的下标 | `s` (int[]) - 整数数组；`x` (int) - 待查找的值 | `int` - 找到返回下标，未找到返回 -1 |
| `lastIndexString` | `lastIndexString(s: string[], x: string) -> int` | 在 string[] 中查找指定值最后一次出现的下标 | `s` (string[]) - 字符串数组；`x` (string) - 待查找的值 | `int` - 找到返回下标，未找到返回 -1 |
| `countInt` | `countInt(s: int[], x: int) -> int` | 统计 int[] 中指定值出现次数 | `s` (int[]) - 整数数组；`x` (int) - 待统计的值 | `int` - 出现次数 |
| `countString` | `countString(s: string[], x: string) -> int` | 统计 string[] 中指定值出现次数 | `s` (string[]) - 字符串数组；`x` (string) - 待统计的值 | `int` - 出现次数 |
| `equalInt` | `equalInt(a: int[], b: int[]) -> bool` | 判断两个 int[] 长度与元素是否完全相等 | `a` (int[]) - 第一个数组；`b` (int[]) - 第二个数组 | `bool` - true 表示相等 |
| `equalStr` | `equalStr(a: string[], b: string[]) -> bool` | 判断两个 string[] 长度与元素是否完全相等 | `a` (string[]) - 第一个数组；`b` (string[]) - 第二个数组 | `bool` - true 表示相等 |
| `reverse` | `reverse(s: ref int[]) -> void` | 原地反转 int[] 数组 | `s` (ref int[]) - 待反转的数组（必须是左值） | 无 |
| `reverseStr` | `reverseStr(s: ref string[]) -> void` | 原地反转 string[] 数组 | `s` (ref string[]) - 待反转的数组（必须是左值） | 无 |
| `cloneInt` | `cloneInt(s: int[]) -> int[]` | 返回 int[] 的独立副本 | `s` (int[]) - 整数数组 | `int[]` - 数组副本 |
| `cloneStr` | `cloneStr(s: string[]) -> string[]` | 返回 string[] 的独立副本 | `s` (string[]) - 字符串数组 | `string[]` - 数组副本 |
| `sliceInt` | `sliceInt(s: int[], from: int, to: int) -> int[]` | 截取 int[] 的半开区间 [from, to) 为新数组（越界钳制） | `s` (int[]) - 源数组；`from` (int) - 起始下标（含）；`to` (int) - 结束下标（不含） | `int[]` - 新数组，区间非法时为空 |
| `sliceStr` | `sliceStr(s: string[], from: int, to: int) -> string[]` | 截取 string[] 的半开区间 [from, to) 为新数组（越界钳制） | `s` (string[]) - 源数组；`from` (int) - 起始下标（含）；`to` (int) - 结束下标（不含） | `string[]` - 新数组，区间非法时为空 |
| `copyInt` | `copyInt(dst: ref int[], src: int[]) -> int` | 将 src 复制到 dst，长度取较短者 | `dst` (ref int[]) - 目标数组；`src` (int[]) - 源数组 | `int` - 实际复制元素个数 |
| `copyStr` | `copyStr(dst: ref string[], src: string[]) -> int` | 将 src 复制到 dst，长度取较短者 | `dst` (ref string[]) - 目标数组；`src` (string[]) - 源数组 | `int` - 实际复制元素个数 |
| `fillInt` | `fillInt(s: ref int[], v: int) -> void` | 将 int[] 的所有元素设为指定值 | `s` (ref int[]) - 待填充的数组（必须是左值）；`v` (int) - 填充值 | 无 |
| `fillStr` | `fillStr(s: ref string[], v: string) -> void` | 将 string[] 的所有元素设为指定值 | `s` (ref string[]) - 待填充的数组（必须是左值）；`v` (string) - 填充值 | 无 |
| `insertInt` | `insertInt(s: ref int[], i: int, v: int) -> void` | 在 int[] 指定索引处插入元素，后续元素后移 | `s` (ref int[]) - 待插入的数组（必须是左值）；`i` (int) - 索引；`v` (int) - 插入值 | 无 |
| `insertStr` | `insertStr(s: ref string[], i: int, v: string) -> void` | 在 string[] 指定索引处插入元素，后续元素后移 | `s` (ref string[]) - 待插入的数组（必须是左值）；`i` (int) - 索引；`v` (string) - 插入值 | 无 |
| `deleteRangeInt` | `deleteRangeInt(s: ref int[], i: int, j: int) -> void` | 删除 int[] 中索引 [i, j) 范围的元素 | `s` (ref int[]) - 待删除的数组（必须是左值）；`i` (int) - 起始索引；`j` (int) - 结束索引 | 无 |
| `deleteRangeStr` | `deleteRangeStr(s: ref string[], i: int, j: int) -> void` | 删除 string[] 中索引 [i, j) 范围的元素 | `s` (ref string[]) - 待删除的数组（必须是左值）；`i` (int) - 起始索引；`j` (int) - 结束索引 | 无 |
| `minInt` | `minInt(s: int[]) -> int` | 返回 int[] 中的最小值，空数组返回 0 | `s` (int[]) - 整数数组 | `int` - 最小值 |
| `maxInt` | `maxInt(s: int[]) -> int` | 返回 int[] 中的最大值，空数组返回 0 | `s` (int[]) - 整数数组 | `int` - 最大值 |
| `sumInt` | `sumInt(s: int[]) -> int` | 返回 int[] 的所有元素之和，空数组返回 0 | `s` (int[]) - 整数数组 | `int` - 元素之和 |
| `minFloat` | `minFloat(s: float[]) -> float` | 返回 float[] 中的最小值，空数组返回 0 | `s` (float[]) - 浮点数数组 | `float` - 最小值 |
| `maxFloat` | `maxFloat(s: float[]) -> float` | 返回 float[] 中的最大值，空数组返回 0 | `s` (float[]) - 浮点数数组 | `float` - 最大值 |
| `sumFloat` | `sumFloat(s: float[]) -> float` | 返回 float[] 的所有元素之和，空数组返回 0 | `s` (float[]) - 浮点数数组 | `float` - 元素之和 |

---

### 2.24 std.base64 —— Base64 编解码

源文件：`axc/std/base64.ax`

> 对标 Go encoding/base64（RFC 4648 标准编码，无换行）。纯 ax 实现：仅依赖 string/int 类型、string.codepointAt()、string.fromCodepoint()、字符串拼接、int[] 数组、位运算。无需 C 原语包装，无需修改编译器 Rust 源码。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `encode` | `encode(input: int[]) -> string` | 对字节数组进行 Base64 标准编码（RFC 4648，无换行） | `input` (int[]) - 待编码的字节数组（每个元素 0-255） | `string` - Base64 编码后的字符串 |
| `decode` | `decode(input: string) -> int[]` | 对 Base64 字符串进行解码，返回原始字节数组 | `input` (string) - Base64 编码的字符串 | `int[]` - 解码后的字节数组，解码失败返回空数组 |

---

### 2.25 std.hex —— 十六进制编解码

源文件：`axc/std/hex.ax`

> 对标 Go encoding/hex（小写十六进制）。纯 ax 实现，模仿 base32.ax 模式。encode 使用 string[] 缓冲 + std.string.join（O(n)）。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `encode` | `encode(input: int[]) -> string` | 对字节数组进行十六进制编码（小写） | `input` (int[]) - 待编码的字节数组 | `string` - 十六进制编码后的字符串 |
| `encodeByte` | `encodeByte(b: int) -> string` | 将单个字节编码为 2 位小写十六进制字符串 | `b` (int) - 字节值 | `string` - 2 位小写十六进制字符串 |
| `decode` | `decode(input: string) -> int[]` | 对十六进制字符串进行解码，返回原始字节数组 | `input` (string) - 十六进制编码的字符串 | `int[]` - 解码后的字节数组，解码失败返回空数组 |
| `decodeToString` | `decodeToString(input: string) -> string` | 将十六进制字符串按码点解码为 UTF-8 字符串 | `input` (string) - 十六进制字符串 | `string` - 解码后的字符串 |
| `isValid` | `isValid(input: string) -> int` | 判断是否为合法十六进制串（偶数长度且全为十六进制字符） | `input` (string) - 待校验字符串 | `int` - 1 表示合法，0 表示非法 |

---

### 2.26 std.crypto.sha1 —— SHA-1 哈希

源文件：`axc/std/crypto/sha1.ax`

> 对标 Go crypto/sha1（RFC 3174，摘要 20 字节）。ax 层仅定义接口，C 层负责 SHA-1 哈希计算。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `sum` | `sum(data: int[]) -> int[]` | 计算字节数组的 SHA-1 摘要 | `data` (int[]) - 待计算的字节数组（每个元素取低 8 位） | `int[]` - SHA-1 摘要字节数组（20 字节） |
| `sumString` | `sumString(s: string) -> int[]` | 计算字符串的 SHA-1 摘要 | `s` (string) - 待计算的字符串 | `int[]` - SHA-1 摘要字节数组（20 字节） |
| `sumFile` | `sumFile(path: string) -> int[]` | 计算文件的 SHA-1 摘要 | `path` (string) - 文件路径 | `int[]` - SHA-1 摘要字节数组（20 字节） |

---

### 2.27 std.crypto.sha256 —— SHA-256 哈希

源文件：`axc/std/crypto/sha256.ax`

> 对标 Go crypto/sha256（FIPS 180-4，摘要 32 字节）。ax 层仅定义接口，C 层负责 SHA-256 哈希计算。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `sum` | `sum(data: int[]) -> int[]` | 计算字节数组的 SHA-256 摘要 | `data` (int[]) - 待计算的字节数组（每个元素取低 8 位） | `int[]` - SHA-256 摘要字节数组（32 字节） |
| `sumString` | `sumString(s: string) -> int[]` | 计算字符串的 SHA-256 摘要 | `s` (string) - 待计算的字符串 | `int[]` - SHA-256 摘要字节数组（32 字节） |
| `sumFile` | `sumFile(path: string) -> int[]` | 计算文件的 SHA-256 摘要 | `path` (string) - 文件路径 | `int[]` - SHA-256 摘要字节数组（32 字节） |

---

### 2.28 std.crypto.sha512 —— SHA-512 哈希

源文件：`axc/std/crypto/sha512.ax`

> 对标 Go crypto/sha512（FIPS 180-4）。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用，不引入 ax 编译器内建能力。
> int[] 在 ax 层用于表示字节数组，C 层对应 ax_arr（元素为 uint8_t）。sum 返回 64 字节的 SHA512 摘要（int[]，长度为 64）。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `sum` | `sum(data: int[]) -> int[]` | 计算数据的 SHA512 哈希摘要（FIPS 180-4） | `data` (int[]) - 待哈希的字节数据（每个元素 0-255） | `int[]` - 64 字节的 SHA512 摘要 |
| `sumString` | `sumString(s: string) -> int[]` | 计算字符串的 SHA512 哈希摘要（FIPS 180-4） | `s` (string) - 待哈希的字符串 | `int[]` - 64 字节的 SHA512 摘要 |
| `sumFile` | `sumFile(path: string) -> int[]` | 计算文件的 SHA512 哈希摘要（FIPS 180-4） | `path` (string) - 文件路径 | `int[]` - 64 字节的 SHA512 摘要 |

---

### 2.29 std.crypto.md5 —— MD5 哈希

源文件：`axc/std/crypto/md5.ax`

> 对标 Go crypto/md5（RFC 1321，摘要 16 字节）。ax 层仅定义接口，C 层负责 MD5 哈希计算。
> 当前为 stub 实现，sum/sumString/sumFile 均返回空数组（len=0）。后续如需真实实现，可在 axrt_md5.c 中填充 MD5 核心算法。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `sum` | `sum(data: int[]) -> int[]` | 计算字节数组的 MD5 摘要 | `data` (int[]) - 待计算的字节数组（每个元素取低 8 位） | `int[]` - MD5 摘要字节数组（16 字节） |
| `sumString` | `sumString(s: string) -> int[]` | 计算字符串的 MD5 摘要 | `s` (string) - 待计算的字符串 | `int[]` - MD5 摘要字节数组（16 字节） |
| `sumFile` | `sumFile(path: string) -> int[]` | 计算文件的 MD5 摘要 | `path` (string) - 文件路径 | `int[]` - MD5 摘要字节数组（16 字节） |

---

### 2.30 std.crypto.aes —— AES 加密

源文件：`axc/std/crypto/aes.ax`

> 对标 Go crypto/aes（FIPS 197，AES 加密标准）。ax 层仅定义接口，C 层依赖 OpenSSL 或类似密码库实现 AES。
> 注意：本模块需要链接密码库（如 -lssl -lcrypto），使用前请确保系统已安装 OpenSSL 开发库。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

密钥长度常量（字节）：`AES_KEY_128 = 16`，`AES_KEY_192 = 24`，`AES_KEY_256 = 32`。
块大小（字节）：`AES_BLOCK_SIZE = 16`。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `newCipher` | `newCipher(key: int[]) -> int[]` | 使用给定密钥创建 AES 加密器句柄 | `key` (int[]) - 密钥字节数组（长度必须为 16/24/32） | `int[]` - AES 加密器句柄，创建失败返回空数组 |
| `encrypt` | `encrypt(cipher: int[], plaintext: int[]) -> int[]` | 使用 AES 加密器对明文进行 ECB 模式加密 | `cipher` (int[]) - AES 加密器句柄；`plaintext` (int[]) - 明文字节数组 | `int[]` - 密文字节数组 |
| `decrypt` | `decrypt(cipher: int[], ciphertext: int[]) -> int[]` | 使用 AES 加密器对密文进行 ECB 模式解密 | `cipher` (int[]) - AES 加密器句柄；`ciphertext` (int[]) - 密文字节数组 | `int[]` - 明文字节数组 |
| `encryptFile` | `encryptFile(key_file: string, src: string, dst: string) -> int` | 使用密钥文件对指定文件进行 AES 加密 | `key_file` (string) - 密钥文件路径；`src` (string) - 源文件路径；`dst` (string) - 目标文件路径 | `int` - 0 表示成功，非 0 表示失败 |
| `decryptFile` | `decryptFile(key_file: string, src: string, dst: string) -> int` | 使用密钥文件对指定文件进行 AES 解密 | `key_file` (string) - 密钥文件路径；`src` (string) - 加密文件路径；`dst` (string) - 目标文件路径 | `int` - 0 表示成功，非 0 表示失败 |

---

### 2.31 std.crypto.hmac —— HMAC 消息认证码

源文件：`axc/std/crypto/hmac.ax`

> 对标 Go crypto/hmac（FIPS 198-1，基于哈希的消息认证码）。ax 层仅定义接口，C 层依赖 OpenSSL 或类似密码库实现 HMAC。
> 注意：本模块需要链接密码库（如 -lssl -lcrypto），使用前请确保系统已安装 OpenSSL 开发库。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

哈希类型常量：`HMAC_MD5 = 0`，`HMAC_SHA1 = 1`，`HMAC_SHA256 = 2`，`HMAC_SHA512 = 3`。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `newMac` | `newMac(key: int[], hash_type: int) -> int[]` | 使用给定密钥和哈希算法创建 HMAC 计算器句柄 | `key` (int[]) - 密钥字节数组；`hash_type` (int) - 哈希类型（HMAC_MD5/SHA1/SHA256/SHA512） | `int[]` - HMAC 计算器句柄，创建失败返回空数组 |
| `sum` | `sum(mac: int[], data: int[]) -> int[]` | 使用 HMAC 计算器对数据计算消息认证码 | `mac` (int[]) - HMAC 计算器句柄；`data` (int[]) - 待计算的数据字节数组 | `int[]` - HMAC 摘要字节数组 |
| `sumString` | `sumString(key: int[], hash_type: int, data: string) -> int[]` | 使用给定密钥和哈希算法对字符串计算 HMAC 摘要 | `key` (int[]) - 密钥字节数组；`hash_type` (int) - 哈希类型；`data` (string) - 待计算的字符串数据 | `int[]` - HMAC 摘要字节数组 |
| `sumFile` | `sumFile(key: int[], hash_type: int, path: string) -> int[]` | 使用给定密钥和哈希算法对文件计算 HMAC 摘要 | `key` (int[]) - 密钥字节数组；`hash_type` (int) - 哈希类型；`path` (string) - 文件路径 | `int[]` - HMAC 摘要字节数组 |

---

### 2.32 std.crypto.tls —— TLS 客户端

源文件：`axc/std/crypto/tls.ax`

> 对标 Go crypto/tls，提供 TLS 客户端能力（底层基于 OpenSSL SSL）。
> 需要在 axc.toml / 发行包中启用 OpenSSL（HAVE_OPENSSL）；未安装 OpenSSL 时所有函数返回错误码/空，不崩溃。
> 句柄约定：ctx/ssl 均以 int 作为 opaque 句柄（底层 SSL_CTX* / ax_tls_conn*）。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `ctxNew` | `ctxNew(verifyPeer: int) -> int` | 创建 TLS 上下文。verifyPeer：1=验证对端证书，0=不验证（自签名/测试用） | `verifyPeer` (int) - 是否验证对端证书 | `int` - 返回 ctx 句柄；失败返回 -1 |
| `ctxSetCaFile` | `ctxSetCaFile(ctx: int, caFile: string) -> int` | 设置 CA 证书文件（用于验证对端证书链） | `ctx` (int) - TLS 上下文句柄；`caFile` (string) - CA 证书文件路径 | `int` - 0 表示成功，-1 表示失败 |
| `ctxFree` | `ctxFree(ctx: int) -> void` | 释放 TLS 上下文 | `ctx` (int) - TLS 上下文句柄 | 无 |
| `connect` | `connect(ctx: int, host: string, port: int, timeoutMs: int) -> int` | 建立 TLS 连接（TCP + TLS 握手） | `ctx` (int) - TLS 上下文句柄；`host` (string) - 目标主机名或 IP；`port` (int) - 目标端口；`timeoutMs` (int) - 连接超时（毫秒） | `int` - 返回 ssl 会话句柄；失败返回 -1 |
| `send` | `send(ssl: int, data: string) -> int` | 通过 TLS 会话发送数据 | `ssl` (int) - TLS 会话句柄；`data` (string) - 要发送的数据 | `int` - 返回已发送字节数；失败返回 -1 |
| `recv` | `recv(ssl: int, maxLen: int, timeoutMs: int) -> string` | 从 TLS 会话接收数据 | `ssl` (int) - TLS 会话句柄；`maxLen` (int) - 最大接收字节数；`timeoutMs` (int) - 接收超时（毫秒） | `string` - 接收到的数据；连接关闭返回 ""；失败返回 "" |
| `close` | `close(ssl: int) -> void` | 关闭 TLS 连接，释放会话句柄及底层 socket | `ssl` (int) - TLS 会话句柄 | 无 |

---

### 2.33 std.crypto.rand —— 加密安全随机数

源文件：`axc/std/crypto/rand.ax`

> 对标 Go crypto/rand（加密安全随机数）。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用，不引入 ax 编译器内建能力。
> int[] 在 ax 层用于表示字节数组，C 层对应 ax_arr（元素为 uint8_t）。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `intN` | `intN(n: int) -> int` | 生成 [0, n) 范围内的加密安全随机整数；n<=0 时返回 0 | `n` (int) - 上限（不包含） | `int` - [0, n) 范围内的随机整数 |
| `bytes` | `bytes(n: int) -> int[]` | 生成 n 个加密安全随机字节 | `n` (int) - 字节数 | `int[]` - n 个随机字节（每个元素 0-255） |
| `read` | `read(buf: int[]) -> int` | 将加密安全随机字节读入缓冲区 | `buf` (int[]) - 目标缓冲区 | `int` - 实际读取的字节数 |

---

### 2.34 std.hash —— 哈希算法

源文件：`axc/std/hash.ax`

> 所有函数均采用纯 ax 语法实现，无需 extern "C"，无需修改编译器 Rust 源码，所有运算在 ax 语言层完成，64 位哈希使用 uint64 类型，采用包装语义，不触发 ax_trap(R_OVERFLOW)。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `adler32` | `adler32(data: int[]) -> int` | 计算整数数组的 Adler-32 校验和（RFC 1950，Go hash/adler32） | `data` (int[]) - 待计算的字节数组（每个元素取低 8 位） | `int` - Adler-32 校验和值 |
| `adler32Update` | `adler32Update(old: int, data: int[]) -> int` | 基于旧校验和值增量计算 Adler-32 | `old` (int) - 旧的校验和值；`data` (int[]) - 新增数据 | `int` - 更新后的 Adler-32 校验和 |
| `crc32` | `crc32(data: int[]) -> int` | 计算整数数组的 CRC-32 校验和（ISO 3309，Go hash/crc32） | `data` (int[]) - 待计算的字节数组 | `int` - CRC-32 校验和值 |
| `crc32Update` | `crc32Update(old: int, data: int[]) -> int` | 基于旧校验和值增量计算 CRC-32 | `old` (int) - 旧的校验和值；`data` (int[]) - 新增数据 | `int` - 更新后的 CRC-32 校验和 |
| `crc64` | `crc64(data: uint64[]) -> uint64` | 计算整数数组的 CRC-64 校验和（ECMA-182，Go hash/crc64） | `data` (uint64[]) - 待计算的字节数组（每个元素取低 8 位） | `uint64` - CRC-64 校验和值 |
| `crc64Update` | `crc64Update(old: uint64, data: uint64[]) -> uint64` | 基于旧校验和值增量计算 CRC-64 | `old` (uint64) - 旧的校验和值；`data` (uint64[]) - 新增数据 | `uint64` - 更新后的 CRC-64 校验和 |
| `fnv32` | `fnv32(data: int[]) -> int` | 计算整数数组的 FNV-1a 32 位哈希（Go hash/fnv） | `data` (int[]) - 待计算的字节数组 | `int` - 32 位哈希值（以 int 形式返回） |
| `fnv32String` | `fnv32String(s: string) -> int` | 计算字符串的 FNV-1a 32 位哈希（Go hash/fnv） | `s` (string) - 待计算的字符串 | `int` - 32 位哈希值（以 int 形式返回） |
| `fnv64` | `fnv64(data: uint64[]) -> uint64` | 计算整数数组的 FNV-1a 64 位哈希（Go hash/fnv） | `data` (uint64[]) - 待计算的字节数组（每个元素取低 8 位） | `uint64` - 64 位哈希值 |
| `fnv64String` | `fnv64String(s: string) -> uint64` | 计算字符串的 FNV-1a 64 位哈希（Go hash/fnv） | `s` (string) - 待计算的字符串 | `uint64` - 64 位哈希值 |

---

### 2.35 std.math.cmp —— 有序值比较

源文件：`axc/std/math/cmp.ax`

> 对标 Go cmp 包，提供有序值比较。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用。C 层实现在 axc/rt/math/cmp/，通过 axrt.h 声明 ax_std_math_cmp_* 原语。2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`，`int32` 统一改为 ax 内建 `int`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `compare` | `compare(a: object, b: object) -> int` | 比较两个有序值 a 和 b | `a` (object) - 第一个值；`b` (object) - 第二个值 | `int` - -1 表示 a < b，0 表示 a == b，1 表示 a > b |
| `less` | `less(a: object, b: object) -> int` | 判断 a 是否小于 b | `a` (object) - 第一个值；`b` (object) - 第二个值 | `int` - 1 表示 a < b，0 表示 a >= b |

---

### 2.35 std.encoding.ascii85 —— ASCII85 编解码

源文件：`axc/std/encoding/ascii85.ax`

> 对标 Go encoding/ascii85（RFC 1924）：ASCII85 二进制到 ASCII 编码。每 4 字节编码为 5 个可打印 ASCII 字符（'!' 到 'u'，ASCII 33-117）。零字节块（4个0）编码为单字符 'z'。输出以 `~>` 结束标记结尾。
> 纯 ax 实现：仅依赖 string/int 类型、整数乘除、字符串拼接、int[] 数组。无需 C 原语包装。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `encode` | `encode(input: int[]) -> string` | 对字节数组进行 ASCII85 编码（RFC 1924），输出以 `~>` 结尾 | `input` (int[]) - 待编码的字节数组（每个元素 0-255） | `string` - ASCII85 编码后的字符串，以 `~>` 结尾；空输入返回 `""` |
| `decode` | `decode(data: string) -> int[]` | 解码 ASCII85 格式字符串，返回原始字节数组 | `data` (string) - ASCII85 编码的字符串（可包含空白，以 `~>` 结尾） | `int[]` - 解码后的字节数组 |

---

### 2.36 std.encoding.asn1 —— ASN.1 DER 编解码

源文件：`axc/std/encoding/asn1.ax`

> 对标 Go encoding/asn1（X.680/X.690 DER）：ASN.1 类型-长度-值（TLV）编解码原语。纯 ax 实现：仅依赖 int/int[]/string 类型、位运算、数组操作、ref 出参。无需 C 原语包装，无需修改编译器 Rust 源码，无需反射。

提供 DER 标识字节、长度字段、基础类型（INTEGER/OCTET STRING/BOOLEAN/NULL/OID/PrintableString/UTCTime/GeneralizedTime）的编码与解码，以及 SEQUENCE/SET 构造类型的打包/拆包。

**标签类常量**：`TagClassUniversal`(0)、`TagClassApplication`(64)、`TagClassContext`(128)、`TagClassPrivate`(192)；**构造位**：`Primitive`(0)、`Constructed`(32)。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `makeTag` | `makeTag(tagClass: int, tagNumber: int, constructed: int) -> int` | 构造 ASN.1 标识字节（tagClass + constructed + tagNumber，tagNumber < 31 时编码在低 5 位） | `tagClass` (int) - 标签类；`tagNumber` (int) - 标签号；`constructed` (int) - Primitive/Constructed | `int` - 标识字节（0..255） |
| `encodeLength` | `encodeLength(length: int) -> int[]` | 将内容长度编码为 DER 长度字节数组（length < 128 短形式 1 字节；>= 128 长形式 0x80\|nbytes 后跟大端长度） | `length` (int) - 内容长度（>= 0） | `int[]` - 长度字节数组 |
| `marshalInteger` | `marshalInteger(value: int) -> int[]` | 将整数编码为 DER INTEGER 内容字节（不含标识与长度，最少字节数，符号位正确） | `value` (int) - 待编码的整数 | `int[]` - DER INTEGER 内容字节 |
| `marshalOctetString` | `marshalOctetString(bytes: int[]) -> int[]` | 将字节数组编码为 DER OCTET STRING 内容字节（原样返回） | `bytes` (int[]) - 待编码的字节 | `int[]` - 内容字节（原样） |
| `marshalBool` | `marshalBool(b: int) -> int[]` | 将布尔值编码为 DER BOOLEAN 内容字节（0 为 false，0xFF 为 true） | `b` (int) - 0 表示 false，非 0 表示 true | `int[]` - 内容字节（1 字节） |
| `marshalNull` | `marshalNull() -> int[]` | 返回 DER NULL 内容字节（空数组，长度为 0） | 无 | `int[]` - 空内容字节 |
| `marshalOID` | `marshalOID(oid: int[]) -> int[]` | 将对象标识符编码为 DER OID 内容字节（首字节 40*first + second，后续组件 base-128 变长编码） | `oid` (int[]) - 组件数组，如 [1,2,840,113549] | `int[]` - DER OID 内容字节 |
| `marshalPrintableString` | `marshalPrintableString(s: string) -> int[]` | 将字符串编码为 DER PrintableString 内容字节（ASCII 字节） | `s` (string) - 待编码字符串 | `int[]` - 内容字节 |
| `marshalUTF8String` | `marshalUTF8String(s: string) -> int[]` | 将字符串编码为 DER UTF8String 内容字节（当前按 ASCII 字节处理） | `s` (string) - 待编码字符串 | `int[]` - 内容字节 |
| `marshalUTCTime` | `marshalUTCTime(s: string) -> int[]` | 将 "YYMMDDhhmmssZ" 格式时间编码为 DER UTCTime 内容字节 | `s` (string) - UTCTime 字符串 | `int[]` - 内容字节 |
| `marshalGeneralizedTime` | `marshalGeneralizedTime(s: string) -> int[]` | 将 "YYYYMMDDhhmmssZ" 格式时间编码为 DER GeneralizedTime 内容字节 | `s` (string) - GeneralizedTime 字符串 | `int[]` - 内容字节 |
| `wrapTLV` | `wrapTLV(tagClass: int, tagNumber: int, constructed: int, contents: int[]) -> int[]` | 将内容字节打包为完整的 DER TLV（标识 + 长度 + 内容） | `tagClass` (int)；`tagNumber` (int)；`constructed` (int)；`contents` (int[]) - 已编码内容字节 | `int[]` - 完整 DER TLV 字节 |
| `marshalSequence` | `marshalSequence(fields: int[][]) -> int[]` | 将多个已编码内容字节打包为 DER SEQUENCE TLV | `fields` (int[][]) - 各字段已编码的 TLV 内容字节数组 | `int[]` - DER SEQUENCE TLV 字节 |
| `marshalSet` | `marshalSet(fields: int[][]) -> int[]` | 将多个已编码内容字节打包为 DER SET TLV | `fields` (int[][]) - 各字段已编码的 TLV 内容字节数组 | `int[]` - DER SET TLV 字节 |
| `readTag` | `readTag(data: int[], pos: int, ref tagClass: int, ref tagNumber: int, ref constructed: int) -> int` | 从 data[pos] 处读取 ASN.1 标识字节，解析出标签类、标签号、构造位 | `data` (int[])；`pos` (int) - 当前位置；`tagClass`/`tagNumber`/`constructed` (ref int) - 输出 | 返回值：读取标识字节后的新位置（pos+1） |
| `readLength` | `readLength(data: int[], pos: int, ref length: int) -> int` | 从 data[pos] 处读取 DER 长度字段 | `data` (int[])；`pos` (int) - 长度字段起始位置；`length` (ref int) - 输出内容长度 | 返回值：读取长度字段后的新位置（内容字节起始）；出错返回 -1 |
| `unmarshalInteger` | `unmarshalInteger(data: int[], ref value: int) -> int` | 将 DER 整个 TLV 字节解码为整数（自动跳过标识与长度） | `data` (int[])；`value` (ref int) - 输出整数 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalOctetString` | `unmarshalOctetString(data: int[], ref bytes: int[]) -> int` | 将 DER OCTET STRING TLV 字节解码为原始字节数组 | `data` (int[])；`bytes` (ref int[]) - 输出字节 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalBool` | `unmarshalBool(data: int[], ref value: int) -> int` | 将 DER BOOLEAN TLV 字节解码为整数（0 为 false，非 0 为 true） | `data` (int[])；`value` (ref int) - 输出值 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalNull` | `unmarshalNull(data: int[]) -> int` | 校验 DER NULL TLV 字节 | `data` (int[]) | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalOID` | `unmarshalOID(data: int[], ref oid: int[]) -> int` | 将 DER OID TLV 字节解码为组件数组 | `data` (int[])；`oid` (ref int[]) - 输出组件数组 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalPrintableString` | `unmarshalPrintableString(data: int[], ref s: string) -> int` | 将 DER PrintableString TLV 字节解码为字符串 | `data` (int[])；`s` (ref string) - 输出字符串 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalUTF8String` | `unmarshalUTF8String(data: int[], ref s: string) -> int` | 将 DER UTF8String TLV 字节解码为字符串（当前按 ASCII 字节处理） | `data` (int[])；`s` (ref string) - 输出字符串 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalUTCTime` | `unmarshalUTCTime(data: int[], ref s: string) -> int` | 将 DER UTCTime TLV 字节解码为 "YYMMDDhhmmssZ" 字符串 | `data` (int[])；`s` (ref string) - 输出字符串 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalGeneralizedTime` | `unmarshalGeneralizedTime(data: int[], ref s: string) -> int` | 将 DER GeneralizedTime TLV 字节解码为 "YYYYMMDDhhmmssZ" 字符串 | `data` (int[])；`s` (ref string) - 输出字符串 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalSequence` | `unmarshalSequence(data: int[], ref contents: int[]) -> int` | 将 DER SEQUENCE TLV 字节解码为内容字节数组（调用者可再次用 readTag/readLength 逐个解析子字段） | `data` (int[])；`contents` (ref int[]) - SEQUENCE 内部字节 | 返回值：0 表示成功，-1 表示失败 |
| `unmarshalSet` | `unmarshalSet(data: int[], ref contents: int[]) -> int` | 将 DER SET TLV 字节解码为内容字节数组 | `data` (int[])；`contents` (ref int[]) - SET 内部字节 | 返回值：0 表示成功，-1 表示失败 |
| `encodeTLV` | `encodeTLV(tagClass: int, tagNumber: int, constructed: int, contents: int[]) -> int[]` | 便捷函数：将给定内容封装为指定标签的完整 DER TLV（等价 wrapTLV） | `tagClass` (int)；`tagNumber` (int)；`constructed` (int)；`contents` (int[]) | `int[]` - 完整 DER TLV 字节 |
| `decodeTLVHeader` | `decodeTLVHeader(data: int[], pos: int, ref tagClass: int, ref tagNumber: int, ref constructed: int, ref length: int) -> int` | 便捷函数：读取 DER TLV 的标识与长度，返回内容起始位置与长度 | `data` (int[])；`pos` (int) - 起始位置；`tagClass`/`tagNumber`/`constructed`/`length` (ref int) - 输出 | 返回值：内容字节起始位置；出错返回 -1 |

---

### 2.36 std.encoding.base32 —— Base32 编解码

源文件：`axc/std/encoding/base32.ax`

> 对标 Go encoding/base32（RFC 4648 标准 Base32 编码，无换行）。Base32 字母表：A-Z2-7，输出长度始终为 8 的倍数，不足补 '='。
> 纯 ax 实现：仅依赖 string/int 类型、string.at()、string.indexOf()、字符串拼接、int[] 数组、位运算。无需 C 原语包装。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `encode` | `encode(input: int[]) -> string` | 对字节数组进行 Base32 标准编码（RFC 4648，无换行） | `input` (int[]) - 待编码的字节数组（每个元素 0-255） | `string` - Base32 编码后的字符串（长度为 8 的倍数，不足补 '='） |
| `decode` | `decode(input: string) -> int[]` | 对 Base32 字符串进行解码，返回原始字节数组 | `input` (string) - Base32 编码的字符串 | `int[]` - 解码后的字节数组，解码失败返回空数组 |

---

### 2.37 std.encoding.xml —— XML 序列化

源文件：`axc/std/encoding/xml.ax`

> 对标 Go encoding/xml，XML 解析与生成。分两层：对象级（object ↔ XML）由 axrt_core.c 的 C 原语 `ax_std_encoding_xml_marshal` / `ax_std_encoding_xml_unmarshal` 承担，ax 层通过 extern "C" + unsafe 调用；文本级（转义/反转义/CDATA/属性解析/去标签/良构校验）全部为纯 ax 实现，仅依赖 C 层线性字符串原语（split/replace/join/indexOf/indexAny/count），不做逐字符拼接，整体 O(n)。
> 2026-12-23 重写：补全 escape/escapeText/unescape/valid/cdata/wrap/parseAttrs/stripTags，函数数 2→15；同步修复运行时 `ax_str_data` 在 -O0 未内联时返回已失效形参副本地址的问题（改为取实参地址的宏实现，并修正 `axrt_syms.c` 内部同类用法）。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `marshal` | `marshal(v: object) -> string` | 将对象序列化为 XML 字符串 | `v` (object) - 待序列化的对象（标量/数组/map） | `string` - XML 字符串 |
| `unmarshal` | `unmarshal(s: string, v: ref object) -> int` | 将 XML 字符串反序列化为对象（元素名为 map 键） | `s` (string) - XML 字符串；`v` (ref object) - 输出对象引用 | `int` - 0 表示成功，非 0 表示失败 |
| `escape` | `escape(s: string) -> string` | 转义五个预定义实体（`& < > " '`），用于文本节点与属性值 | `s` (string) - 原始字符串 | `string` - 转义结果；不含特殊字符时直接返回原串（零分配） |
| `escapeText` | `escapeText(s: string) -> string` | 仅转义文本节点必需的 `& < >` | `s` (string) - 原始文本 | `string` - 转义结果；不含特殊字符时零分配 |
| `unescape` | `unescape(s: string) -> string` | 反转义命名实体与 `&#NN;` / `&#xHH;` 数字实体，未知实体原样保留 | `s` (string) - 含实体的字符串 | `string` - 反转义结果；不含 `&` 时零分配 |
| `valid` | `valid(s: string) -> int` | 良构性校验：单根元素、标签配对、引号成对、声明/注释/CDATA 闭合（支持嵌套与属性值内 `>`；XML 声明与 DOCTYPE 仅允许在根元素前） | `s` (string) - 待检查的 XML 文本 | `int` - 1 表示良构，0 表示不合法 |
| `cdata` | `cdata(s: string) -> string` | 将文本包裹为 CDATA 段，内部 `]]>` 自动拆分以保证合法 | `s` (string) - 原始文本 | `string` - `<![CDATA[...]]>` 片段 |
| `wrap` | `wrap(name: string, text: string) -> string` | 用指定标签名包裹文本（文本自动按 escapeText 转义） | `name` (string) - 标签名；`text` (string) - 文本内容 | `string` - `<name>text</name>` 片段 |
| `parseAttrs` | `parseAttrs(tag: string) -> map<string, string>` | 解析开始标签或属性文本中的键值对（支持双引号/单引号/无引号值），属性值自动反转义 | `tag` (string) - 如 `<a href="x" id='y'>` 或 `href="x" id='y'` | `map<string, string>` - 属性名到值的映射 |
| `stripTags` | `stripTags(s: string) -> string` | 移除标记只保留文本节点内容（不解码实体，需要时再 unescape） | `s` (string) - XML 片段 | `string` - 去除标签后的文本 |
| `digitVal` | `digitVal(ch: string) -> int` | （内部辅助）单字符解析为 0..15 数字值 | `ch` (string) - 单个字符 | `int` - 数字值，非法返回 -1 |
| `decodeEntity` | `decodeEntity(name: string) -> string` | （内部辅助）解码单个实体名 | `name` (string) - 不含 `&` 与 `;` 的实体名 | `string` - 解码结果；无法识别返回 `&name;` |
| `isNameStart` | `isNameStart(c: int) -> bool` | （内部辅助）判断码点是否为标签名首字符 | `c` (int) - 码点 | `bool` - 是否合法 |
| `isNameChar` | `isNameChar(c: int) -> bool` | （内部辅助）判断码点是否为标签名后续字符 | `c` (int) - 码点 | `bool` - 是否合法 |
| `findTagEnd` | `findTagEnd(chunk: string) -> int` | （内部辅助）查找标签结束 `>`，跳过引号内的 `>` | `chunk` (string) - `<` 之后的片段 | `int` - `>` 的索引，未找到返回 -1 |

---

### 2.38 std.path —— 斜杠分隔路径操作

源文件：`axc/std/path.ax`

> 对标 Go path 包（斜杠分隔路径，与 OS 路径分隔符无关）。仅依赖内建字符串方法（lastIndexOf/startsWith/endsWith/split）与 C 层线性 join（ax_str_join），不依赖 axrt C 原语，无需在编译器 Rust 源码中注册。
> path 模块处理斜杠分隔的路径，不依赖操作系统路径分隔符（与 std.filepath 不同）。
> 2026-12-24 重写：join/clean 改用 `string[]` 缓冲 + 线性 join，`clean` 的 `..` 回退改用 `resize(len-1)` 原地缩尾，`dir/base/ext` 改用 `lastIndexOf` + 单次切片。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `join` | `join(parts: string[]) -> string` | 将多个路径片段连接为单一路径，用斜杠分隔 | `parts` (string[]) - 路径片段数组 | `string` - 连接后的路径字符串 |
| `dir` | `dir(path: string) -> string` | 返回路径的目录部分（去掉最后一个斜杠及其后的部分） | `path` (string) - 文件路径 | `string` - 目录部分字符串 |
| `base` | `base(path: string) -> string` | 返回路径的文件名部分（最后一个斜杠之后的部分） | `path` (string) - 文件路径 | `string` - 文件名部分字符串 |
| `ext` | `ext(path: string) -> string` | 返回路径的扩展名（最后一个点之后的部分，含点） | `path` (string) - 文件路径 | `string` - 扩展名字符串（含点），无扩展名返回空字符串 |
| `clean` | `clean(path: string) -> string` | 规范化路径，删除冗余的斜杠并解析 . 和 .. | `path` (string) - 待规范化的路径 | `string` - 规范化后的路径字符串 |
| `isAbs` | `isAbs(path: string) -> bool` | 判断路径是否为绝对路径（以斜杠开头） | `path` (string) - 待判断的路径 | `bool` - true 表示绝对路径 |

---

### 2.39 std.locale —— 本地化

源文件：`axc/std/locale.ax`

> 对标 C <locale.h>：setlocale / localeconv，本地化与国际化支持。ax 层仅包装 axrt C 原语，通过 extern "C" 声明 + unsafe 块调用，不引入 ax 编译器内建能力。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `setlocale` | `setlocale(category: int, locale: string) -> string` | 设置或查询本地化类别，对标 C setlocale() | `category` (int) - 本地化类别（0=LC_ALL, 1=LC_COLLATE, 2=LC_CTYPE, 3=LC_MONETARY, 4=LC_NUMERIC, 5=LC_TIME, 6=LC_MESSAGES）；`locale` (string) - 本地化名称，如 "C", "en_US.UTF-8", "zh_CN.UTF-8"；若为空字符串，则仅查询当前设置而不修改 | `string` - 成功返回当前本地化名称，失败返回空字符串 |
| `localeconv` | `localeconv() -> string` | 获取本地化数字/货币格式信息，对标 C localeconv() | 无 | `string` - 格式化的本地化信息字符串，如 "decimal_point=.;thousands_sep=,;grouping=3;int_curr_symbol=USD;..." |

---

### 2.40 std.unicode.utf8 —— UTF-8 处理

源文件：`axc/std/unicode/utf8.ax`

> 对标 Go unicode/utf8，以及 C 字符处理（ctype.h）。纯 ax 实现：仅依赖 string.codepointAt()、string.fromCodepoint()、string.at()、string.chars()、string.containsRune()、string.len()、string.byteLen() 等内建方法，无需 C 原语包装，无需修改编译器 Rust 源码。2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `valid` | `valid(s: string) -> int` | 判断字符串 s 是否为合法的 UTF-8 编码 | `s` (string) - 待验证的字符串 | `int` - 1 表示合法，0 表示不合法 |
| `runeCount` | `runeCount(s: string) -> int` | 返回字符串 s 中的 UTF-8 码点（rune）数量 | `s` (string) - 待计算的字符串 | `int` - 码点数量 |
| `decodeRune` | `decodeRune(s: string, start: int) -> int` | 从码点索引 start 处解码一个 UTF-8 码点，返回其整数值 | `s` (string) - 主字符串；`start` (int) - 码点索引 | `int` - 解码出的码点值，索引越界返回 -1 |
| `runeStart` | `runeStart(s: string, i: int) -> int` | 判断码点索引 i 是否为有效的码点位置 | `s` (string) - 主字符串；`i` (int) - 码点索引 | `int` - 1 表示有效，0 表示无效 |
| `encodeRune` | `encodeRune(rune: int) -> string` | 将码点 rune 编码为 UTF-8 字符串 | `rune` (int) - Unicode 码点值 | `string` - UTF-8 编码后的字符串 |
| `runeLen` | `runeLen(rune: int) -> int` | 返回码点 rune 的 UTF-8 编码字节长度 | `rune` (int) - Unicode 码点值 | `int` - 编码字节长度（1-4），无效码点返回 -1 |
| `isDigit` | `isDigit(c: int) -> int` | 判断字符 c 是否为数字字符（仅处理 ASCII 0-9） | `c` (int) - 待判断的字符码点 | `int` - 1 表示是数字，0 表示不是 |
| `isAlpha` | `isAlpha(c: int) -> int` | 判断字符 c 是否为字母字符（仅处理 ASCII a-zA-Z） | `c` (int) - 待判断的字符码点 | `int` - 1 表示是字母，0 表示不是 |
| `isSpace` | `isSpace(c: int) -> int` | 判断字符 c 是否为空白字符（仅处理 ASCII 空白：空格/制表/换行等） | `c` (int) - 待判断的字符码点 | `int` - 1 表示是空白，0 表示不是 |
| `isLower` | `isLower(c: int) -> int` | 判断字符 c 是否为小写字母（仅处理 ASCII a-z） | `c` (int) - 待判断的字符码点 | `int` - 1 表示是小写，0 表示不是 |
| `isUpper` | `isUpper(c: int) -> int` | 判断字符 c 是否为大写字母（仅处理 ASCII A-Z） | `c` (int) - 待判断的字符码点 | `int` - 1 表示是大写，0 表示不是 |
| `isAlnum` | `isAlnum(c: int) -> int` | 判断字符 c 是否为字母或数字（仅处理 ASCII） | `c` (int) - 待判断的字符码点 | `int` - 1 表示是字母或数字，0 表示不是 |
| `toUpper` | `toUpper(c: int) -> int` | 将单个字符 c 转换为大写（仅处理 ASCII a-z<->A-Z） | `c` (int) - 待转换的字符码点 | `int` - 转换后的字符码点 |
| `toLower` | `toLower(c: int) -> int` | 将单个字符 c 转换为小写（仅处理 ASCII A-Z<->a-z） | `c` (int) - 待转换的字符码点 | `int` - 转换后的字符码点 |

---

### 2.41 std.unicode.utf16 —— UTF-16 编解码

源文件：`axc/std/unicode/utf16.ax`

> 对标 Go unicode/utf16，实现 UTF-16 编码与解码。纯 ax 实现：仅依赖 string.codepointAt()、string.fromCodepoint()、string.at()、string.len()、int[] 数组、位运算。无需 C 原语包装，无需修改编译器 Rust 源码。2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `encode` | `encode(s: string) -> int[]` | 将字符串 s 编码为 UTF-16 码单元数组（int[]，每个元素为一个码单元） | `s` (string) - 待编码的字符串 | `int[]` - UTF-16 码单元数组 |
| `decode` | `decode(s: int[]) -> string` | 将 UTF-16 码单元数组解码为字符串 | `s` (int[]) - UTF-16 码单元数组 | `string` - 解码后的字符串 |
| `runeCount` | `runeCount(s: string) -> int` | 返回字符串 s 编码为 UTF-16 后的码单元数量 | `s` (string) - 待计算的字符串 | `int` - UTF-16 码单元数量 |

### 2.41.1 std.unicode.utf32 —— UTF-32 编解码

源文件：`axc/std/unicode/utf32.ax`

> 对标 Go unicode/utf32。UTF-32 中每个 Unicode 码点直接对应一个 32 位码单元，无需代理对。纯 ax 实现：仅依赖 string.codepointAt()、std.unicode.utf8.encodeRune()、string.len()、int[] 数组，已在 `rust/src/sema/mod.rs` 的 `STDLIB_MODULES` 中注册。2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `encode` | `encode(s: string) -> int[]` | 将字符串 s 编码为 UTF-32 码单元数组（每个元素为一个 Unicode 码点） | `s` (string) - 待编码的字符串 | `int[]` - UTF-32 码单元数组 |
| `decode` | `decode(s: int[]) -> string` | 将 UTF-32 码单元数组解码为字符串 | `s` (int[]) - UTF-32 码单元数组 | `string` - 解码后的字符串 |
| `runeCount` | `runeCount(s: string) -> int` | 返回字符串 s 中的 Unicode 码点数量（等同于 UTF-32 码单元数量） | `s` (string) - 待计算的字符串 | `int` - 码点数量 |

---

### 2.42 std.regexp —— 正则表达式

源文件：`axc/std/regexp.ax`

> 对标 Go regexp（RE2 语法子集）与 POSIX ERE 常用语法。**纯 ax 实现**（不依赖 C `regex.h`，跨平台一致）：
> 1. 解析：递归下降把模式解析为 AST（`int[]` 扁平节点表，节点类型 `N_EMPTY/LIT/ANY/CLASS/BOL/EOL/CONCAT/ALT/STAR/PLUS/QUEST/REPEAT`）；
> 2. 编译：Thompson NFA 字节码，每条指令 4 个 int `[op, a, b, c]`（`OP_CHAR/ANY/CLASS/SPLIT/JMP/BOL/EOL/MATCH`），`{n,m}` 展开为 NFA，无回溯爆炸；
> 3. 执行：有序 Pike VM（线程优先级 = 左分支优先），线性时间 O(n·m)，语义为 leftmost-first（与 Go 一致）；
> 4. 码点索引：模式与主题串均按 Unicode 码点处理，`.` 匹配单个码点，`*` 等返回的索引均为码点索引（与 `std.string` 各函数一致，可直接配合 `string.mid/left` 等使用）。
>
> 句柄为 `int[]`（头部魔数 `0x41585245` "AXRE" + 指令数 + 4 int 头部），由作用域自动释放，无需手工 `free`。
> 与 C 层仅保留 3 个 UTF-8 线性辅助原语（`ax_regexp_utf8_codepoints/ax_regexp_utf8_offsets/ax_regexp_slice_bytes`），消除 ax 字符串逐码点访问的 O(n²)。
>
> 支持语法：字面量、`.`（任意码点，默认不匹配 `\n`）、`^` `$` 锚点、`[...]` `[^...]` 字符类（区间 `a-z`、转义、`\d \D \w \W \s \S`、`]` 作首字符为字面量、`-` 在首尾为字面量）、`|` 选择、`(...)` 分组、`(?:...)` 非捕获分组、内联标志 `(?i)`（ASCII 忽略大小写）/`(?m)`（多行锚点）/`(?s)`（dotall）及可作用域的 `(?i:...)`/`(?-i)`、量词 `* + ? {n} {n,} {n,m}` 及惰性后缀 `?`、转义 `\n \r \t \f \v \a \\ \. \* ...`、`\xHH`、`\uHHHH`。
> 暂不支持：捕获组提取（`(...)` 仅分组）、`\b`/`\B` 词边界、反向引用、Unicode 属性类 `\p{...}`。
> 限制：单次编译字节码上限 `RE_MAX_CODE_INTS = 400000`（超出判为非法模式），重复次数上限 `RE_MAX_COUNT = 99999`。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `compile` | `compile(pattern: string) -> int[]` | 编译正则表达式模式，返回 NFA 程序句柄 | `pattern` (string) - 正则表达式模式字符串 | `int[]` - 程序句柄；模式非法返回空数组 |
| `isValid` | `isValid(pattern: string) -> bool` | 判断模式语法是否合法 | `pattern` (string) - 正则模式 | `bool` - true 合法，false 语法错误 |
| `isMatch` | `isMatch(re: int[], s: string) -> int` | 判断 s 中是否存在匹配 re 的子串（部分匹配，对标 Go `MatchString`） | `re` (int[]) - 正则句柄；`s` (string) - 待匹配字符串 | `int` - 1 存在匹配，0 不匹配或句柄非法 |
| `fullMatch` | `fullMatch(re: int[], s: string) -> int` | 判断 re 是否完整匹配整个 s（等价 `^(?:re)$`） | `re` (int[]) - 正则句柄；`s` (string) - 待匹配字符串 | `int` - 1 整串匹配，0 否则 |
| `matches` | `matches(pattern: string, s: string) -> int` | 一次性便捷匹配：编译模式并判断 s 中是否存在匹配 | `pattern` (string) - 正则模式；`s` (string) - 待匹配字符串 | `int` - 1 匹配，0 不匹配或模式非法 |
| `find` | `find(re: int[], s: string) -> int` | 查找 s 中首次匹配的起始位置 | `re` (int[]) - 正则句柄；`s` (string) - 待搜索字符串 | `int` - 起始码点索引，未找到返回 -1 |
| `findIndex` | `findIndex(re: int[], s: string) -> int[]` | 查找 s 中首次匹配的范围 [start, end) | `re` (int[]) - 正则句柄；`s` (string) - 待搜索字符串 | `int[]` - 两元数组 [start, end)（码点索引），未找到或句柄非法返回 [-1, -1] |
| `findString` | `findString(re: int[], s: string) -> string` | 返回 s 中首次匹配到的子串（对标 Go `FindString`） | `re` (int[]) - 正则句柄；`s` (string) - 待搜索字符串 | `string` - 匹配子串，未找到返回 "" |
| `findAllIndex` | `findAllIndex(re: int[], s: string) -> int[]` | 查找所有不重叠匹配的范围 | `re` (int[]) - 正则句柄；`s` (string) - 待搜索字符串 | `int[]` - 扁平数组 `[s0, e0, s1, e1, ...]`（码点索引），无匹配返回空数组；与 Go 一致忽略紧邻前一匹配的空匹配 |
| `findAll` | `findAll(re: int[], s: string) -> string[]` | 返回所有不重叠匹配到的子串 | `re` (int[]) - 正则句柄；`s` (string) - 待搜索字符串 | `string[]` - 匹配子串数组，无匹配返回空数组 |
| `replace` | `replace(re: int[], s: string, replacement: string) -> string` | 把所有不重叠匹配替换为 replacement（字面量替换，不解析 `$` 引用） | `re` (int[]) - 正则句柄；`s` (string) - 原字符串；`replacement` (string) - 替换文本 | `string` - 替换后的字符串；无匹配时返回 s 的副本 |
| `replaceFirst` | `replaceFirst(re: int[], s: string, replacement: string) -> string` | 仅把首个匹配替换为 replacement（字面量替换） | `re` (int[]) - 正则句柄；`s` (string) - 原字符串；`replacement` (string) - 替换文本 | `string` - 替换后的字符串；无匹配时返回 s 的副本 |
| `split` | `split(re: int[], s: string) -> string[]` | 按 re 的所有匹配分割 s（等价 `splitN(re, s, -1)`） | `re` (int[]) - 正则句柄；`s` (string) - 待分割字符串 | `string[]` - 分割后的片段数组 |
| `splitN` | `splitN(re: int[], s: string, n: int) -> string[]` | 按 re 分割 s，最多返回 n 个片段（对标 Go `regexp.Split`） | `re` (int[]) - 正则句柄；`s` (string) - 待分割字符串；`n` (int) - 片段上限：n<0 全部、n==0 空数组、n>0 至多 n 段 | `string[]` - 分割后的片段数组 |
| `quoteMeta` | `quoteMeta(s: string) -> string` | 转义 s 中的全部正则元字符，使结果可被 `compile` 当作字面量模式 | `s` (string) - 原始字符串 | `string` - 转义后的模式字符串 |
| `regexp_free` | `regexp_free(re: int[]) -> void` | 兼容旧 API 的释放函数；句柄为纯 ax `int[]` 随作用域自动释放，本函数为空操作 | `re` (int[]) - 正则句柄（可忽略） | 无 |

---

### 2.43 std.compress.gzip —— gzip 压缩

源文件：`axc/std/compress/gzip.ax`

> 对标 Go compress/gzip（RFC 1952），以及 C zlib 库。ax 层仅定义接口，C 层依赖 zlib（libz）实现 gzip 压缩/解压。
> 注意：本模块需要链接 zlib（-lz），使用前请确保系统已安装 zlib 开发库。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `compress` | `compress(data: int[]) -> int[]` | 对字节数组进行 gzip 压缩 | `data` (int[]) - 待压缩的字节数组（每个元素取低 8 位） | `int[]` - 压缩后的 gzip 格式字节数组 |
| `decompress` | `decompress(data: int[]) -> int[]` | 对 gzip 压缩的字节数组进行解压 | `data` (int[]) - gzip 格式的压缩字节数组 | `int[]` - 解压后的原始字节数组 |
| `compressFile` | `compressFile(src: string, dst: string) -> int` | 将源文件 gzip 压缩后写入目标文件 | `src` (string) - 源文件路径；`dst` (string) - 目标文件路径 | `int` - 0 表示成功，非 0 表示失败 |
| `decompressFile` | `decompressFile(src: string, dst: string) -> int` | 将 gzip 压缩文件解压后写入目标文件 | `src` (string) - 压缩文件路径；`dst` (string) - 目标文件路径 | `int` - 0 表示成功，非 0 表示失败 |

---

### 2.44 std.compress.zlib —— zlib 压缩

源文件：`axc/std/compress/zlib.ax`

> 对标 Go compress/zlib（RFC 1950），以及 C zlib 库。ax 层仅定义接口，C 层依赖 zlib（libz）实现 zlib 压缩/解压。
> 注意：本模块需要链接 zlib（-lz），使用前请确保系统已安装 zlib 开发库。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

压缩级别常量（与 zlib 保持一致）：`Z_NO_COMPRESSION = 0`，`Z_BEST_SPEED = 1`，`Z_BEST_COMPRESSION = 9`，`Z_DEFAULT_COMPRESSION = -1`。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `compress` | `compress(data: int[]) -> int[]` | 对字节数组进行 zlib 压缩（默认压缩级别） | `data` (int[]) - 待压缩的字节数组 | `int[]` - 压缩后的 zlib 格式字节数组 |
| `decompress` | `decompress(data: int[]) -> int[]` | 对 zlib 压缩的字节数组进行解压 | `data` (int[]) - zlib 格式的压缩字节数组 | `int[]` - 解压后的原始字节数组 |
| `compressLevel` | `compressLevel(data: int[], level: int) -> int[]` | 对字节数组进行指定压缩级别的 zlib 压缩 | `data` (int[]) - 待压缩的字节数组；`level` (int) - 压缩级别（Z_NO_COMPRESSION/Z_BEST_SPEED/Z_BEST_COMPRESSION 等） | `int[]` - 压缩后的 zlib 格式字节数组 |
| `compressFile` | `compressFile(src: string, dst: string) -> int` | 将源文件 zlib 压缩后写入目标文件 | `src` (string) - 源文件路径；`dst` (string) - 目标文件路径 | `int` - 0 表示成功，非 0 表示失败 |
| `decompressFile` | `decompressFile(src: string, dst: string) -> int` | 将 zlib 压缩文件解压后写入目标文件 | `src` (string) - 压缩文件路径；`dst` (string) - 目标文件路径 | `int` - 0 表示成功，非 0 表示失败 |

---

### 2.45 std.compress.bzip2 —— bzip2 压缩

源文件：`axc/std/compress/bzip2.ax`

> 对标 Go compress/bzip2（bzip2 算法），以及 C libbzip2 库。ax 层仅定义接口，C 层依赖 libbzip2 实现 bzip2 压缩/解压。
> 注意：本模块需要链接 libbzip2（-lbz2），使用前请确保系统已安装 bzip2 开发库。若系统未安装 libbzip2，compress/decompress 将返回空数组或错误码。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `compress` | `compress(data: int[]) -> int[]` | 对字节数组进行 bzip2 压缩 | `data` (int[]) - 待压缩的字节数组（每个元素取低 8 位） | `int[]` - 压缩后的 bzip2 格式字节数组 |
| `decompress` | `decompress(data: int[]) -> int[]` | 对 bzip2 压缩的字节数组进行解压 | `data` (int[]) - bzip2 格式的压缩字节数组 | `int[]` - 解压后的原始字节数组 |

---

### 2.46 std.compress.flate —— DEFLATE 压缩

源文件：`axc/std/compress/flate.ax`

> 对标 Go compress/flate（RFC 1951，DEFLATE 算法），以及 C zlib 库。ax 层仅定义接口，C 层依赖 zlib（libz）实现 DEFLATE 压缩/解压。
> 注意：本模块需要链接 zlib（-lz），使用前请确保系统已安装 zlib 开发库。若系统未安装 zlib，compress/decompress 将返回空数组或错误码。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `compress` | `compress(data: int[]) -> int[]` | 对字节数组进行 DEFLATE 压缩 | `data` (int[]) - 待压缩的字节数组（每个元素取低 8 位） | `int[]` - 压缩后的 DEFLATE 格式字节数组 |
| `decompress` | `decompress(data: int[]) -> int[]` | 对 DEFLATE 压缩的字节数组进行解压 | `data` (int[]) - DEFLATE 格式的压缩字节数组 | `int[]` - 解压后的原始字节数组 |

---

### 2.47 std.compress.zip —— ZIP 归档

源文件：`axc/std/compress/zip.ax`

> 对标 Go archive/zip（ZIP 归档格式）。ax 层仅定义接口，C 层负责 ZIP 归档的读写。
> 注意：ZIP 格式基于 DEFLATE 压缩（RFC 1951），C 层可复用 zlib 实现。当前为 stub 实现，open 返回 -1，read 返回空数组，close 为空操作。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `open` | `open(path: string) -> int` | 打开 ZIP 文件并返回句柄 | `path` (string) - ZIP 文件路径 | `int` - 文件句柄，0 表示打开失败 |
| `read` | `read(z: int, name: string) -> int[]` | 读取 ZIP 归档中指定名称的文件内容 | `z` (int) - ZIP 文件句柄；`name` (string) - 归档内文件名 | `int[]` - 文件内容字节数组 |
| `close` | `close(z: int) -> void` | 关闭 ZIP 文件句柄 | `z` (int) - ZIP 文件句柄 | 无 |

---

### 2.48 std.compress.tar —— TAR 归档

源文件：`axc/std/compress/tar.ax`

> 对标 Go archive/tar（TAR 归档格式）。ax 层仅定义接口，C 层负责 TAR 归档的读写。
> 注意：TAR 格式是未压缩的归档格式，常与 gzip 配合使用（.tar.gz）。当前为 stub 实现，read 返回空数组，write 返回 0 表示失败。
> 2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `read` | `read(f: File) -> int[]` | 从 TAR 归档中读取下一条记录的内容 | `f` (File) - TAR 归档文件句柄 | `int[]` - 记录内容字节数组 |
| `write` | `write(f: File, header: string, data: int[]) -> int` | 将数据写入 TAR 归档中的一条记录 | `f` (File) - TAR 归档文件句柄；`header` (string) - 记录头信息（文件名等元数据）；`data` (int[]) - 记录内容字节数组 | `int` - 0 表示写入失败，非 0 表示成功 |

---

### 2.49 std.math.big —— 任意精度整数

源文件：`axc/std/math/big.ax`

> 对标 Go math/big，任意精度整数运算。纯 ax 实现：仅依赖内建 string/int 类型、内建字符串方法、int[]/string[] 数组，无需在编译器 Rust 源码中注册。
> 2026-12-24 重写：内部数值统一为低位在前 `int[]`（索引 0 为个位），输入字符串仅解析一次；`divAbs/modAbs` 改用竖式长除逐位试商 0..9，复杂度由 O(10ⁿ) 降至 O(n·m)；输出用 `string[]` 缓冲 + 一次性 `"".join`，消除逐字符前置拼接与 `a + ""` 副本 hack。适配 ax 的 string 参数移动语义（string 参数在函数返回时自动释放，int[] 参数不释放）。

内部辅助函数：

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `bigStripSign` | `bigStripSign(s: string) -> string` | 去掉字符串前的负号，返回绝对值字符串 | `s` (string) - 带符号或不带符号的数字字符串 | `string` - 绝对值字符串 |
| `bigStripLeadingZeros` | `bigStripLeadingZeros(s: string) -> string` | 去掉字符串前导零，保留至少一位 | `s` (string) - 数字字符串 | `string` - 去前导零后的字符串 |
| `bigCmpAbs` | `bigCmpAbs(a: string, b: string) -> int` | 比较两个绝对值字符串的大小 | `a` (string), `b` (string) - 绝对值数字字符串 | `int` - 1 表示 a>b，0 表示 a=b，-1 表示 a<b |
| `bigAddAbs` | `bigAddAbs(a: string, b: string) -> string` | 两个绝对值字符串相加（从低位到高位，处理进位） | `a` (string), `b` (string) - 绝对值数字字符串 | `string` - 相加结果 |
| `bigSubAbs` | `bigSubAbs(a: string, b: string) -> string` | 两个绝对值字符串相减（要求 \|a\| >= \|b\|，从低位到高位，处理借位） | `a` (string), `b` (string) - 绝对值数字字符串，\|a\| >= \|b\| | `string` - 相减结果 |
| `bigMulAbs` | `bigMulAbs(a: string, b: string) -> string` | 两个绝对值字符串相乘（长乘法，结果存入 int[] 数组） | `a` (string), `b` (string) - 绝对值数字字符串 | `string` - 相乘结果 |
| `bigDivAbs` | `bigDivAbs(a: string, b: string) -> string` | 两个绝对值字符串相除（长除法，向零取整，商为整数） | `a` (string), `b` (string) - 绝对值数字字符串，b != "0" | `string` - 相除商（向零取整） |
| `bigSignOf` | `bigSignOf(s: string) -> int` | 判断字符串是否为负数（以 "-" 开头） | `s` (string) - 数字字符串 | `int` - 1 表示负数，0 表示非负数 |
| `bigModAbs` | `bigModAbs(a: string, b: string) -> string` | 两个绝对值字符串取模（长除法一遍式，直接返回余数） | `a` (string), `b` (string) - 绝对值数字字符串，b != "0" | `string` - 取模余数 |

模块级函数：

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `add` | `add(a: string, b: string) -> string` | 大整数相加（支持负数） | `a` (string), `b` (string) - 大整数字符串 | `string` - 相加结果 |
| `mul` | `mul(a: string, b: string) -> string` | 大整数相乘（支持负数） | `a` (string), `b` (string) - 大整数字符串 | `string` - 相乘结果 |
| `div` | `div(a: string, b: string) -> string` | 大整数相除（向零取整，支持负数，除数为 0 时返回 "0"） | `a` (string), `b` (string) - 大整数字符串 | `string` - 相除商 |
| `mod` | `mod(a: string, b: string) -> string` | 大整数取模（a % b，结果符号与被除数 a 相同，除数为 0 时返回 "0"） | `a` (string), `b` (string) - 大整数字符串 | `string` - 取模余数 |
| `gcd` | `gcd(a: string, b: string) -> string` | 两大整数最大公约数（欧几里得算法，结果始终为正） | `a` (string), `b` (string) - 大整数字符串 | `string` - 最大公约数 |

---

### 2.50 std.iter —— 迭代器

源文件：`axc/std/iter.ax`

> 对标 Go iter，迭代器定义与操作。纯 ax 实现：仅依赖内建 int / int[] / func 类型与数组方法 push / resize / len / 索引，无需在编译器 Rust 源码中注册。2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `seq` | `seq(f: func(int)int) -> int` | 序列迭代器，反复调用 f(i)，直到 f(i) 返回 0 为止 | `f` (func(int)int) - 迭代函数，f(i) 返回下一个值，返回 0 表示结束 | `int` - 已迭代的次数 |
| `rangeSeq` | `rangeSeq(start: int, end: int) -> int[]` | 范围迭代，返回 [start, end) 的整数数组 | `start` (int) - 起始值；`end` (int) - 结束值（不含） | `int[]` - 整数数组 |
| `mapIter` | `mapIter(it: int[], f: func(int)int) -> int[]` | 迭代器映射，对每个元素调用 f，返回映射后的数组 | `it` (int[]) - 输入数组；`f` (func(int)int) - 映射函数 | `int[]` - 映射后的数组 |
| `filter` | `filter(it: int[], f: func(int)int) -> int[]` | 迭代器过滤，保留 f 返回非 0 的元素 | `it` (int[]) - 输入数组；`f` (func(int)int) - 过滤函数 | `int[]` - 过滤后的数组 |

---

### 2.51 std.net.http —— HTTP/HTTPS 客户端

源文件：`axc/std/net/http.ax`

> 对标 Go net/http，提供 HTTP/HTTPS GET/POST 客户端能力。底层使用 std.net.socket 的 TCP Socket 原语（http://）及 std.crypto.tls 的 TLS 原语（https://）实现 HTTP 协议收发，无需在编译器 Rust 源码中注册。2026-12-24 重写：统一文件头部为 JSDoc 风格；代码逻辑保持不变。
> URL 格式支持 http://host[:port]/path 和 https://host[:port]/path；默认端口 http=80，https=443。响应按 Connection: close 读取，不支持 Keep-Alive、分块传输。
> HTTPS 需要系统安装 OpenSSL（HAVE_OPENSSL）；未安装时 https 请求返回状态码 -1 空体。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `get` | `get(url: string) -> string` | 发送 HTTP/HTTPS GET 请求，返回响应体字符串 | `url` (string) - 目标 URL，如 "http://example.com/api/data" 或 "https://example.com/api/data" | `string` - HTTP 响应体；请求失败时返回空字符串 |
| `post` | `post(url: string, contentType: string, body: string) -> string` | 发送 HTTP/HTTPS POST 请求，返回响应体字符串 | `url` (string) - 目标 URL；`contentType` (string) - Content-Type，如 "application/json"；`body` (string) - 请求体内容 | `string` - HTTP 响应体；请求失败时返回空字符串 |
| `getStatus` | `getStatus(url: string) -> int` | 发送 HTTP/HTTPS GET 请求，返回 HTTP 状态码 | `url` (string) - 目标 URL | `int` - HTTP 状态码（如 200、404、500）；请求失败时返回 -1 |
| `postStatus` | `postStatus(url: string, contentType: string, body: string) -> int` | 发送 HTTP/HTTPS POST 请求，返回 HTTP 状态码 | `url` (string) - 目标 URL；`contentType` (string) - Content-Type，如 "application/json"；`body` (string) - 请求体内容 | `int` - HTTP 状态码（如 200、201、400 等）；请求失败时返回 -1 |

---

### 2.52 std.net.socket —— TCP Socket

源文件：`axc/std/net/socket.ax`

> 对标 Go net。本模块为 axrt C Socket 原语的 ax 层薄包装，使用 extern "C" 声明 + unsafe 块调用 C 原语，是 net/http 纯 ax 实现的底层依赖。2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。
> Socket 句柄在 ax 层映射为 int（底层 fd / SOCKET，int64_t）。
> 错误码约定（与 axrt_net.c 一致）：connect：成功返回 socket 句柄（>=0），失败返回 -1；send：成功返回已发送字节数，失败返回 -1；recv：成功返回已接收字节数 (>0)，连接关闭返回 0，失败返回 -1；close：成功返回 0，失败返回 1。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `connect` | `connect(host: string, port: int, timeout_ms: int) -> int` | 建立 TCP 连接到指定主机和端口 | `host` (string) - 目标主机名或 IP；`port` (int) - 目标端口；`timeout_ms` (int) - 连接超时（毫秒，<=0 表示阻塞） | `int` - 成功返回 socket 句柄（>=0），失败返回 -1 |
| `send` | `send(sock: int, data: string) -> int` | 通过 socket 发送数据 | `sock` (int) - socket 句柄；`data` (string) - 要发送的数据 | `int` - 成功返回已发送字节数，失败返回 -1 |
| `recv` | `recv(sock: int, max_len: int, timeout_ms: int) -> string` | 从 socket 接收数据，返回接收到的字符串 | `sock` (int) - socket 句柄；`max_len` (int) - 最大接收字节数；`timeout_ms` (int) - 接收超时（毫秒） | `string` - 接收到的数据；连接关闭返回空字符串；失败返回空字符串 |
| `close` | `close(sock: int) -> int` | 关闭 socket 连接 | `sock` (int) - socket 句柄 | `int` - 0 表示成功，非 0 表示失败 |

---

### 2.53 os.exec —— 外部命令执行

源文件：`axc/std/os/exec.ax`

> 对标 Go os/exec，外部命令执行。ax 层薄包装 axrt_os.c C 原语（`ax_os_exec_command` / `ax_os_exec_run` / `ax_os_exec_output`），通过 extern "C" 声明 + unsafe 块调用，无需修改编译器 Rust 源码。2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `command` | `command(name: string, args: string[]) -> int` | 创建外部命令句柄 | `name` (string) - 命令名；`args` (string[]) - 参数列表 | `int` - 命令句柄（>=0 表示成功，-1 表示失败） |
| `start` | `start(name: string, args: string[]) -> int` | command 的别名，创建外部命令句柄 | `name` (string) - 命令名；`args` (string[]) - 参数列表 | `int` - 命令句柄（>=0 表示成功，-1 表示失败） |
| `run` | `run(cmd: int) -> int` | 运行外部命令 | `cmd` (int) - 命令句柄 | `int` - 退出码（0 表示成功，非 0 表示失败，-1 表示句柄无效） |
| `output` | `output(cmd: int) -> string` | 运行命令并获取标准输出 | `cmd` (int) - 命令句柄 | `string` - 标准输出内容；句柄无效或执行失败返回空字符串 |
| `runAndOutput` | `runAndOutput(cmd: int) -> string` | 运行命令并获取标准输出（与 output 同义） | `cmd` (int) - 命令句柄 | `string` - 标准输出内容；句柄无效或执行失败返回空字符串 |

---

### 2.54 os.user —— 用户信息查询

源文件：`axc/std/os/user.ax`

> 对标 Go os/user，用户信息查询。ax 层薄包装 axrt_core.c C 原语（`ax_os_user_current` / `ax_os_user_lookup`）及 std.os 的 C 原语，通过 extern "C" 声明 + unsafe 块调用，无需修改编译器 Rust 源码。2026-12-24 重写：统一文件头部为 JSDoc 风格，`extern "C"` 块注释改为 `//`；代码逻辑保持不变。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `current` | `current() -> string` | 获取当前登录用户名 | 无 | `string` - 当前用户名；失败返回空字符串 |
| `lookup` | `lookup(username: string) -> string` | 按用户名查询用户信息（Unix 支持 getpwnam，Windows 暂不支持按名查询） | `username` (string) - 用户名 | `string` - 用户名（匹配成功返回用户名，否则空字符串） |
| `homeDir` | `homeDir() -> string` | 获取当前用户的主目录路径（复用 std.os.userHomeDir） | 无 | `string` - 主目录路径；无法确定时返回空字符串 |
| `uid` | `uid() -> int` | 获取当前用户 ID（复用 std.os.getuid） | 无 | `int` - 当前用户 ID |
| `gid` | `gid() -> int` | 获取当前组 ID（复用 std.os.getgid） | 无 | `int` - 当前组 ID |
| `username` | `username() -> string` | current 的别名，获取当前登录用户名 | 无 | `string` - 当前用户名；失败返回空字符串 |

---

### 2.55 std.assert —— 测试断言

源文件：`axc/std/assert.ax`

> C2 内建测试框架的断言库：配合 @test 函数与 `axc test` 子命令使用。断言失败时打印 ASSERT FAILED 详情（含期望值/实际值）并 exit(1)——测试 runner（codegen 生成）因此失败即停，输出停在出错的测试上。2026-12-24 重写统一 `/** ... */` 风格。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `assertTrue` | `assertTrue(cond: bool, msg: string) -> void` | 断言条件为真；失败打印消息并以退出码 1 终止 | `cond` (bool) - 断言条件；`msg` (string) - 失败时的说明 | 无 |
| `assertFalse` | `assertFalse(cond: bool, msg: string) -> void` | 断言条件为假；失败打印消息并以退出码 1 终止 | `cond` (bool) - 断言条件；`msg` (string) - 失败时的说明 | 无 |
| `assertEqInt` | `assertEqInt(actual: int, expected: int, msg: string) -> void` | 断言两个整数相等；失败打印期望值与实际值并以退出码 1 终止 | `actual` (int) - 实际值；`expected` (int) - 期望值；`msg` (string) - 失败时的说明 | 无 |
| `assertEqStr` | `assertEqStr(actual: string, expected: string, msg: string) -> void` | 断言两个字符串相等；失败打印期望值与实际值并以退出码 1 终止 | `actual` (string) - 实际值；`expected` (string) - 期望值；`msg` (string) - 失败时的说明 | 无 |

---

### 2.56 std.db.sqlite —— SQLite 数据库

源文件：`axc/std/db/sqlite.ax`

> 对标 Go database/sql + SQLite 驱动，提供 SQLite 嵌入式数据库能力（底层基于 libsqlite3）。
> 需要在 axc.toml / 发行包中链接 libsqlite3（HAVE_SQLITE3）；未安装 SQLite 开发库时所有函数返回错误码/空，不崩溃。
> 句柄约定：db/stmt 均以 int 作为 opaque 句柄（底层 sqlite3* / sqlite3_stmt*）。
> 步进返回码：100=有数据行，101=无更多数据，负值=错误。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `open` | `open(path: string) -> int` | 打开 SQLite 数据库文件 | `path` (string) - 数据库文件路径 | `int` - db 句柄（>=0）；失败返回 -1；未安装 SQLite 时始终返回 -1，不崩溃 |
| `exec` | `exec(db: int, sql: string) -> int` | 执行 SQL 语句（无结果集，如 CREATE/INSERT/UPDATE/DELETE） | `db` (int) - open 返回的句柄；`sql` (string) - SQL 语句 | `int` - 0 表示成功，非 0 表示失败 |
| `prepare` | `prepare(db: int, sql: string) -> int` | 准备 SQL 语句（可带 ? 占位符，用于参数化查询） | `db` (int) - open 返回的句柄；`sql` (string) - SQL 语句 | `int` - stmt 句柄（>=0）；失败返回 -1 |
| `bindText` | `bindText(stmt: int, idx: int, text: string) -> int` | 绑定文本参数 | `stmt` (int) - prepare 返回的句柄；`idx` (int) - 占位符序号（从 1 开始）；`text` (string) - 绑定的文本值 | `int` - 0 表示成功，-1 表示失败 |
| `bindInt` | `bindInt(stmt: int, idx: int, val: int) -> int` | 绑定整数参数 | `stmt` (int) - prepare 返回的句柄；`idx` (int) - 占位符序号（从 1 开始）；`val` (int) - 绑定的整数值 | `int` - 0 表示成功，-1 表示失败 |
| `step` | `step(stmt: int) -> int` | 执行准备好的语句一步 | `stmt` (int) - prepare 返回的句柄 | `int` - 100=有数据行（可读列）、101=无更多数据、负值=错误 |
| `columnText` | `columnText(stmt: int, col: int) -> string` | 读取当前行指定列的文本值 | `stmt` (int) - step 返回 100 的 stmt；`col` (int) - 列索引（从 0 开始） | `string` - 列文本；列为 NULL 时返回 "" |
| `columnInt` | `columnInt(stmt: int, col: int) -> int` | 读取当前行指定列的整数值 | `stmt` (int) - step 返回 100 的 stmt；`col` (int) - 列索引（从 0 开始） | `int` - 列整数值 |
| `columnCount` | `columnCount(stmt: int) -> int` | 获取当前结果集的列数 | `stmt` (int) - prepare 返回的句柄 | `int` - 列数 |
| `finalize` | `finalize(stmt: int) -> int` | 最终化准备好的语句，释放资源 | `stmt` (int) - prepare 返回的句柄 | `int` - 0 表示成功，-1 表示失败 |
| `close` | `close(db: int) -> int` | 关闭数据库连接，释放 db 句柄 | `db` (int) - open 返回的句柄 | `int` - 0 表示成功，-1 表示失败 |

---

### 2.57 std.sort —— 排序与二分查找

源文件：`axc/std/sort.ax`

> 2026-12-23 重写：选择排序（O(n²)）全部改为原地堆排序 Heapsort（O(n log n) 最坏成立、O(1) 额外空间、迭代实现不依赖递归栈）；补全 `float64sAreSorted` 与 `searchFloat64s`；float64 比较改用 `std.math.compare` 保证 NaN 语义可控；二分中点改用 `lo + (hi - lo) / 2` 避免溢出。
> 2026-12-24 重写：统一文件头部与函数注释为 JSDoc 风格，`int32` 强制转换改为 ax 内建 `int`；代码逻辑保持不变。
> 注意：与编译器内建 `sort` 模块（裸名 `sort.ints(arr)`）不同，本模块通过 `import std.sort` 使用，排序函数为 `ref` 参数，调用写 `std.sort.ints(&mut arr)`。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `ints` | `ints(s: ref int[]) -> void` | int[] 原地升序排序（堆排序 O(n log n)） | `s` (ref int[]) - 待排序数组（左值，调用后移走） | 无 |
| `strings` | `strings(s: ref string[]) -> void` | string[] 原地升序排序（字典序，堆排序） | `s` (ref string[]) - 待排序数组（左值） | 无 |
| `float64s` | `float64s(s: ref float64[]) -> void` | float64[] 原地升序排序（堆排序） | `s` (ref float64[]) - 待排序数组（左值） | 无 |
| `intsAreSorted` | `intsAreSorted(s: int[]) -> bool` | 判断 int[] 是否升序有序 | `s` (int[]) - 整数数组 | `bool` - true 表示已排序 |
| `stringsAreSorted` | `stringsAreSorted(s: string[]) -> bool` | 判断 string[] 是否升序有序 | `s` (string[]) - 字符串数组 | `bool` - true 表示已排序 |
| `float64sAreSorted` | `float64sAreSorted(s: float64[]) -> bool` | 判断 float64[] 是否升序有序（NaN 视为乱序） | `s` (float64[]) - 浮点数组 | `bool` - true 表示已排序 |
| `searchInts` | `searchInts(s: int[], x: int) -> int` | 有序 int[] 二分查找，未命中返回插入位置 | `s` (int[]) - 已排序数组；`x` (int) - 待查找值 | `int` - 索引或插入位置 |
| `searchStrings` | `searchStrings(s: string[], x: string) -> int` | 有序 string[] 二分查找，未命中返回插入位置 | `s` (string[]) - 已排序数组；`x` (string) - 待查找值 | `int` - 索引或插入位置 |
| `searchFloat64s` | `searchFloat64s(s: float64[], x: float64) -> int` | 有序 float64[] 二分查找，未命中返回插入位置 | `s` (float64[]) - 已排序数组；`x` (float64) - 待查找值 | `int` - 索引或插入位置 |

---

### 2.58 std.html.template —— HTML 模板引擎

源文件：`axc/std/html/template.ax`

> 对标 Go html/template / text/template 的简化版模板引擎，纯 ax 实现（扁平数组 AST + 执行态字段，无 extern "C"、无 unsafe）。支持 `{{ .Field }}` 变量替换（HTML 转义）、`{{ .Field | raw }}` 原样输出、`{{ if .Field }}...{{ end }}` 条件（支持嵌套）、`{{ $v := .Field }}` / `{{ $v := "literal" }}` 变量赋值与 `{{ $v }}` 引用。数据模型：`map<string, string>`，缺失键与空串均渲染为空。已在 `rust/src/sema/mod.rs` 的 `STDLIB_MODULES` 中注册（第 64 项）。
>
> **ax 源码书写注意**：ax 字符串字面量中 `{{` 是转义序列（→ 字面 `{`），模板 action 在 ax 源码中必须写成**四花括号** `{{{{ .Field }}}}`（运行时字符串为 `{{ .Field }}`）。单花括号 `{` 单独出现不受影响。测试参见 `tests/core/run/html_template_test.ax`（14 用例全 PASS）。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `New` | `New(name: string) -> Template` | 创建一个新的空模板对象 | `name` (string) - 模板名称 | `Template` - 新模板实例（未解析） |
| `Parse` | `Parse(name: string, text: string) -> Template` | 解析模板文本，构建扁平数组 AST | `name` (string) - 模板名称；`text` (string) - 模板文本 | `Template` - 解析后的模板；失败时 `parsed=0` 且 `errMsg` 非空 |
| `Execute` | `Execute(tmpl: Template, data: map<string, string>) -> string` | 用数据执行模板（实参按移动语义转入） | `tmpl` (Template) - 模板；`data` (map<string, string>) - 数据表 | `string` - 渲染结果；未解析模板返回空串 |
| `Escape` | `Escape(s: string) -> string` | HTML 转义五个预留字符（& < > " '） | `s` (string) - 原始字符串 | `string` - 转义后字符串；不含特殊字符时原样返回 |
| `Unescape` | `Unescape(s: string) -> string` | HTML 反转义常见实体（&amp; &lt; &gt; &quot; &#39; &apos; &nbsp;） | `s` (string) - 转义后字符串 | `string` - 还原后字符串 |

Template 类方法：`parse`（内部解析）、`execute`（执行渲染）、`execNode`/`lookupValue`/`evalExpr`/`appendNode`/`attachChild`（内部辅助）。

---

### 2.59 std.math.cmplx —— 复数运算

源文件：`axc/std/math/cmplx.ax`

> 对标 Go math/cmplx：复数基本运算。纯 ax 实现，无需 `extern "C"`，无需修改编译器 Rust 源码。
> 提供 `Cmplx` 类与模块级函数 `CmplxNew`/`Conj`/`Abs2`。transcendent 函数（Exp/Log/Sqrt/Sin/Cos）因 `std.math` 符号未导出，暂不提供。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `CmplxNew` | `CmplxNew(real: float, imag: float) -> Cmplx` | 创建复数 z = real + imag*i | `real` (float) - 实部；`imag` (float) - 虚部 | `Cmplx` - 复数实例 |
| `Conj` | `Conj(z: Cmplx) -> Cmplx` | 返回复数 z 的共轭 conj(z) = real - imag*i | `z` (Cmplx) - 复数 | `Cmplx` - 共轭复数 |
| `Abs2` | `Abs2(z: Cmplx) -> float` | 返回复数 z 的平方模 \|z\|^2 = real^2 + imag^2 | `z` (Cmplx) - 复数 | `float` - 平方模的值 |

`Cmplx` 类方法：

| 方法名 | 签名 | 功能 |
|--------|------|------|
| `Add` | `Add(w: Cmplx) -> Cmplx` | 加法：z + w |
| `Sub` | `Sub(w: Cmplx) -> Cmplx` | 减法：z - w |
| `Mul` | `Mul(w: Cmplx) -> Cmplx` | 乘法：z * w = (ac - bd) + (ad + bc)i |
| `Div` | `Div(w: Cmplx) -> Cmplx` | 除法：z / w = ((ac + bd) + (bc - ad)i) / (c^2 + d^2) |
| `Conj` | `Conj() -> Cmplx` | 共轭：conj(z) = real - imag*i |
| `Abs2` | `Abs2() -> float` | 平方模：\|z\|^2 = real^2 + imag^2 |

---

### 2.60 std.mime —— MIME 类型查表

源文件：`axc/std/mime.ax`

> 对标 Go mime：MIME 类型与文件扩展名的互查。纯 ax 实现，无需 `extern "C"`，无需修改编译器 Rust 源码。
> 注意：扩展名参数应传小写形式（如 ".html"）。大写扩展名请先转小写再传入。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `TypeByExtension` | `TypeByExtension(ext: string) -> string` | 根据文件扩展名查找对应的 MIME 类型 | `ext` (string) - 文件扩展名（如 ".html" 或 "html"，建议小写） | `string` - MIME 类型字符串，未找到返回 "" |
| `ExtensionsByType` | `ExtensionsByType(typ: string) -> string` | 根据 MIME 类型查找对应的文件扩展名（返回首个匹配） | `typ` (string) - MIME 类型字符串（如 "text/html"） | `string` - 扩展名（含点，如 ".html"），未找到返回 "" |

内部查表支持：html/htm、css、js、json、txt、xml、png、jpg/jpeg、gif、svg、pdf、zip、tar、gz、mp3、wav、mp4、csv。

---

### 2.61 std.mime.multipart —— 多部分 MIME 消息构造

源文件：`axc/std/mime/multipart.ax`

> 对标 Go mime/multipart：多部分 MIME 消息构造。纯 ax 实现，无需 `extern "C"`，无需修改编译器 Rust 源码。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `NewWriter` | `NewWriter(boundary: string) -> Writer` | 创建 multipart 写入器 | `boundary` (string) - 分隔符，空字符串表示自动生成 | `Writer` - 写入器实例 |

`Writer` 类方法：

| 方法名 | 签名 | 功能 |
|--------|------|------|
| `CreatePart` | `CreatePart(contentType: string) -> int` | 创建一个新部分，追加分隔符头部，返回当前内容长度 |
| `WritePart` | `WritePart(data: string) -> void` | 写入当前部分的内容（追加到 content 末尾） |
| `Close` | `Close() -> string` | 完成消息，追加最终分隔符，返回完整内容 |
| `ContentType` | `ContentType() -> string` | 返回 Content-Type 头部值（含 boundary） |

---

### 2.62 std.mime.quotedprintable —— Quoted-Printable 编解码

源文件：`axc/std/mime/quotedprintable.ax`

> 对标 Go mime/quotedprintable：可打印引用编码（Quoted-Printable，RFC 2045）。纯 ax 实现，无需 `extern "C"`，无需修改编译器 Rust 源码。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `Encode` | `Encode(s: string) -> string` | 对字符串进行 Quoted-Printable 编码 | `s` (string) - 待编码字符串 | `string` - 编码后的字符串 |
| `Decode` | `Decode(s: string) -> string` | 对 Quoted-Printable 编码的字符串进行解码 | `s` (string) - 待解码字符串 | `string` - 解码后的字符串 |

---

### 2.63 std.net.smtp —— SMTP 客户端

源文件：`axc/std/net/smtp.ax`

> 对标 Go net/smtp：SMTP 客户端，提供邮件发送功能。依赖 `std.net.socket` 的 TCP Socket 原语建立连接，依赖 `std.net.mail` 的 Address/Message 类构造邮件。纯 ax 实现，extern "C" 仅通过 `std.net.socket` 间接依赖 C 原语。

| 函数名 | 签名 | 功能 | 输入参数 | 输出参数 |
|--------|------|------|----------|----------|
| `dial` | `dial(addr: string) -> Client` | 连接到 SMTP 服务器 | `addr` (string) - "host:port" 格式的地址 | `Client` - SMTP 客户端；连接失败时 sock 为 -1 |
| `send` | `send(addr: string, from: string, to: Address[], msg: Message) -> int` | 发送邮件便捷函数（连接、发送、断开） | `addr` (string) - SMTP 服务器地址；`from` (string) - 发件人；`to` (Address[]) - 收件人列表；`msg` (Message) - 邮件消息 | `int` - 0 表示成功，非 0 表示失败 |

`Client` 类方法：

| 方法名 | 签名 | 功能 |
|--------|------|------|
| `command` | `command(cmd: string) -> int` | 发送 SMTP 命令并读取响应，返回响应码（前 3 位数字） |
| `sendMail` | `sendMail(from: string, to: Address[], msg: Message) -> int` | 发送邮件（HELO/MAIL FROM/RCPT TO/DATA/QUIT 流程） |
| `Close` | `Close() -> void` | 关闭连接 |

---

## 三、与编译器内建模块的区分

| 类别 | 模块 | 实现方式 | 是否需 import | 示例 |
|------|------|----------|---------------|------|
| 编译器内建 | db/fmt/log/maps/reflect/sort/unique | Rust 编译器端硬编码，无 ax 源码 | 否（裸模块名直接使用） | `sort.ints(arr)`、`log.print(...)`、`fmt.printf(...)` |
| 标准库 | std.*（72 个模块） | ax 语法编写，位于 `axc/std/*.ax` | 是（`import std.xxx`） | `import std.io; io.writeLine(...)` |

**铁律**：编译器内建模块与标准库模块严格互斥，不得并存；BUILTIN_MODULES 已清空，不保留单段兼容别名。

---

## 四、已知问题与预存在错误

以下 ax 源码文件因编译器预存在问题，无法通过 `axc check` 独立编译（与本文档生成无关，不影响 `import std.xxx` 后的正常使用）：

| 文件 | 错误 | 说明 |
|------|------|------|
| `axc/std/errors.ax` | E3024 | 模块级函数被编译器误认为变量声明（预存在，非本次注释引入） |
| `axc/std/math.ax` | E3018 | `sqrt`/`pow`/`exp`/`log` 与 extern "C" 中的 C 库函数同名冲突（预存在） |
| `axc/std/rand.ax` | E3018 | `int`/`float` 是内建类型名，不能作为函数名（预存在） |

### 4.1 语义迁移未完成模块（compile-std 跳过）

以下 4 个模块初版按 Go 引用语义生成，存在 `new X(args)` 非法构造语法、接口方法声明缺分号、`override` 关键字等损伤，`axc compile-std` 会以解析错误跳过预编译（不影响其余 58 个模块，解析失败模块不注入联合编译环境）。**语法级修复已备好**（见工作区 `std_semantic_migration_wip.patch`：构造器调用、接口分号、去 override、`\0` 转义、ring 的 move 回读复活），但修复后进入语义分析会暴露更深层问题并**传播到全部模块**（联合编译一损俱损），故补丁暂不入树，待一次性完成语义迁移后再应用：

| 模块 | 语法级问题（补丁已修） | 语义级剩余问题 |
|------|------------------------|----------------|
| `std.container.list` | `new Element(v)`/`new List()` ×5 | `Element` 类引用 null 哨兵（`this.root = null`、`return null`）需改可空类型 `Element?` 或哨兵对象；`insertAfter`/`insertBefore` 的 move 追踪（E7001）需逐处「回读复活」 |
| `std.container.ring` | `new Ring(null)` ×2 | 同 list 的 null 哨兵；`RingNew` 的 move 追踪已验证「回读复活」方案（运行时指针共享、字段不掏空） |
| `std.context` | 接口声明缺分号、`override` ×N、`new emptyCtx()` 等 | `Channel` 类型未定义/未导入（与内建冲突）、接口引用判空、`object` 字段 null |
| `std.io.fs` | `"\x00"` 非法转义、接口缺分号、`override` ×8、`new` ×6 | `FileInfo`/`FSFile` null 返回与赋值、`object` 字段 null、子类构造器需 `: Base(args)` 初始化列表（E3035） |

迁移要点：ax 类引用（非接口）不支持字面量 `null` 赋值（E4001），需用显式可空类型 `T?`；move 语义（E7001）下「变量→字段赋值」后复用需经字段回读复活（已验证运行时安全）；联合编译中语义错误会传播到全部模块（与解析错误「跳过隔离」不同），迁移须四模块同步完成。

---
