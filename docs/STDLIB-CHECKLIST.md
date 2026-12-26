# axlang 标准库 — Go 标准库对照检查清单

> **用途**：对照 Go 标准库完整包列表，逐项核对 axlang 标准库 (`axc/std/`) 的补全进度。
> **规则**：每完成一个 ax 模块，需同步：
> 1. 在本文件将对应行状态改为 `✅ 已实现`（或 `⚠️ stub` / `△ 部分`）；
> 2. 在 `rust/src/sema/mod.rs` 的 `STDLIB_MODULES` 注册模块名并计数递增；
> 3. 在 `docs/STDLIB-ACTUAL.md` 概览表新增该模块行并更新底部统计；
> 4. 按文件名逐个 `git add` → `git commit` → 推送 Gitee/GitHub。
> **禁止**：不得使用 `git add -A`；不得将 `.bak_*` 备份文件加入提交。

---

## 状态图例

| 符号 | 含义 |
|---|---|
| `✅` | 已实现：axc/std/ 下有源码，已注册 STDLIB_MODULES，功能基本可用 |
| `⚠️` | stub：仅存根/部分功能，不建议生产直接使用 |
| `❌` | 缺失：axlang 尚未实现，待补全 |
| `△` | 部分：功能分散在其他模块，无独立对标包 |
| `—` | 内建：axlang 编译器内建模块（INTERNAL_BUILTINS），无 axc/std 源码 |

优先级：`P0` > `P1` > `P2` > `P3`，P0 为当前优先补全项。

---

## 一、核心库（Core）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| bufio | std.bufio | ✅ | — | |
| bytes | std.bytes | ✅ | — | |
| cmp | std.math.cmp | ✅ | — | |
| context | std.context | ✅ | P0 | 已实现：上下文传递与取消 |
| errors | std.errors | ✅ | — | |
| flag | std.flag | ✅ | — | |
| fmt | — | — | — | 编译器内建 INTERNAL_BUILTINS |
| io | std.io | ✅ | — | |
| io/fs | std.io.fs | ✅ | P0 | 已实现：文件系统抽象 |
| log | std.log | ✅ | — | |
| log/slog | （缺失） | ❌ | — | |
| maps | — | — | — | 编译器内建 INTERNAL_BUILTINS |
| reflect | — | — | — | 编译器内建 INTERNAL_BUILTINS |
| sort | std.sort | ✅ | — | |
| strconv | std.strconv | ✅ | — | |
| strings | std.string | △ | — | 字符串基础在 std.string，无独立 strings 包 |
| sync | std.sync | ✅ | — | |
| sync/atomic | std.atomic | ✅ | — | |
| testing | std.assert | △ | — | 测试断言仅 std.assert |
| time | std.time | ✅ | — | |
| unique | — | — | — | 编译器内建 INTERNAL_BUILTINS |

---

## 二、压缩与归档（Compress / Archive）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| archive/tar | std.compress.tar | ⚠️ | — | stub |
| archive/zip | std.compress.zip | ⚠️ | — | stub |
| compress/bzip2 | std.compress.bzip2 | ✅ | — | |
| compress/flate | std.compress.flate | ✅ | — | |
| compress/gzip | std.compress.gzip | ✅ | — | |
| compress/lzw | std.compress.lzw | ✅ | P2 | 已实现：LZW 变长字典压缩/解缩压，纯 ax，compress/decompress |
| compress/zlib | std.compress.zlib | ✅ | — | |

---

## 三、容器（Container）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| container/heap | std.container.heap | ✅ | P1 | 已实现：int[] 最小堆 |
| container/list | std.container.list | ✅ | P1 | 已实现：int 双向链表 |
| container/ring | std.container.ring | ✅ | P1 | 已实现：object 环形链表 |

---

## 四、加密（Crypto）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| crypto | （缺失） | ❌ | — | 基础包 |
| crypto/aes | std.crypto.aes | ✅ | — | |
| crypto/cipher | std.crypto.cipher | ✅ | P2 | 已实现：Block 接口定义、CBC/CTR/CFB/OFB 模式骨架、XOR 辅助函数（纯 ax，无 C 原语依赖） |
| crypto/des | （缺失） | ❌ | — | |
| crypto/dsa | （缺失） | ❌ | — | |
| crypto/ecdsa | （缺失） | ❌ | — | |
| crypto/ed25519 | （缺失） | ❌ | — | |
| crypto/elliptic | （缺失） | ❌ | — | |
| crypto/hmac | std.crypto.hmac | ✅ | — | |
| crypto/md5 | std.crypto.md5 | ✅ | — | |
| crypto/rand | std.crypto.rand | ✅ | — | |
| crypto/rc4 | （缺失） | ❌ | — | |
| crypto/rsa | （缺失） | ❌ | — | |
| crypto/sha1 | std.crypto.sha1 | ✅ | — | |
| crypto/sha256 | std.crypto.sha256 | ✅ | — | |
| crypto/sha512 | std.crypto.sha512 | — | — | docs 表列出，未确认是否入 STDLIB_MODULES |
| crypto/subtle | std.crypto.subtle | ✅ | P2 | 已实现：恒定时间比较（ConstantTimeCompare / ConstantTimeEq / ConstantTimeByteEq / ConstantTimeLessOrEq / ConstantTimeCopy），纯 ax，无 C 原语依赖 |
| crypto/tls | std.crypto.tls | ✅ | — | |
| crypto/x509 | （缺失） | ❌ | — | |
| crypto/x509/pkix | （缺失） | ❌ | — | |

---

## 五、数据库（Database）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| database/sql | （缺失） | ❌ | — | 通用 sql 接口 |
| database/sql/driver | std.db.sqlite | △ | — | 仅 SQLite 驱动，非通用 sql 接口 |

---

## 六、编码与序列化（Encoding）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| encoding/ascii85 | std.encoding.ascii85 | ✅ | — | |
| encoding/asn1 | std.encoding.asn1 | ✅ | — | ASN.1 DER 编解码（对标 Go encoding/asn1），纯 ax，marshal/unmarshal INTEGER/OCTET STRING/BOOLEAN/NULL/OID/PrintableString/SEQUENCE/SET |
| encoding/base32 | std.encoding.base32 | ✅ | — | |
| encoding/base64 | std.base64 | ✅ | — | |
| encoding/binary | std.encoding.binary | ✅ | — | 已实现（二进制读写） |
| encoding/csv | std.csv | ✅ | — | |
| encoding/gob | （缺失） | ❌ | — | |
| encoding/hex | std.hex | ✅ | — | |
| encoding/json | std.json | ✅ | — | |
| encoding/pem | std.encoding.pem | ✅ | — | |
| encoding/xml | std.encoding.xml | ✅ | — | |

---

## 七、HTML 与模板（HTML / Template）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| html | （缺失） | ❌ | — | |
| html/escape | （缺失） | ❌ | — | Escape/Unescape 已并入 std.html.template |
| html/template | std.html.template | ✅ | P1 | 简化版模板引擎：`{{ .Field }}` 转义替换 / `\| raw` / `{{ if }}` 嵌套 / `{{ $v := }}` 赋值；测试 14/14 PASS |
| text/template | （缺失） | ❌ | — | |

---

## 八、图像（Image）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| image | （缺失） | ❌ | — | |
| image/color | （缺失） | ❌ | — | |
| image/draw | （缺失） | ❌ | — | |
| image/gif | （缺失） | ❌ | — | |
| image/jpeg | （缺失） | ❌ | — | |
| image/png | （缺失） | ❌ | — | |

---

## 九、数学（Math）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| math | std.math | ✅ | — | |
| math/bits | std.math.bits | ✅ | — | 已实现（整数位操作） |
| math/cmplx | std.math.cmplx | ✅ | P3 | 已实现：Cmplx 类与 Conj/Abs2/Add/Sub/Mul/Div 模块级函数，纯 ax 实现 |
| math/rand | std.rand | △ | — | 基础随机数，无独立 rand 包 |
| math/big | std.math.big | ✅ | — | |

---

## 十、MIME

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| mime | std.mime | ✅ | P3 | 已实现：TypeByExtension/ExtensionsByType 查表，纯 ax |
| mime/multipart | std.mime.multipart | ✅ | P3 | 已实现：Writer 类与 NewWriter，multipart 分段构造，纯 ax |
| mime/quotedprintable | std.mime.quotedprintable | ✅ | P3 | 已实现：Encode/Decode Quoted-Printable，纯 ax |

---

## 十一、网络（Net）

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| net | （缺失） | ❌ | — | |
| net/http | std.net.http | ✅ | — | |
| net/http/cgi | （缺失） | ❌ | — | |
| net/http/cookiejar | （缺失） | ❌ | — | |
| net/http/fcgi | （缺失） | ❌ | — | |
| net/http/httptest | （缺失） | ❌ | — | |
| net/http/httputil | （缺失） | ❌ | — | |
| net/http/pprof | （缺失） | ❌ | — | |
| net/mail | std.net.mail | ✅ | P2 | 已实现：Address 类、Message 类、parseAddress/parseAddressList、formatAddress/formatAddressList、newMessage（纯 ax，依赖 std.string.slice） |
| net/rpc | （缺失） | ❌ | — | |
| net/rpc/jsonrpc | （缺失） | ❌ | — | |
| net/smtp | std.net.smtp | ✅ | P2 | 已实现：Client 类、dial/send 便捷函数，依赖 std.net.socket 和 std.net.mail |
| net/textproto | （缺失） | ❌ | — | |
| net/url | std.net.url | ✅ | — | |

---

## 十二、操作系统 / 路径 / Unicode 等

| Go 包 | axlang 对应模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|---|
| os | std.os | ✅ | — | |
| os/exec | std.os.exec | ✅ | — | |
| os/signal | std.signal | ✅ | — | |
| os/user | std.os.user | ✅ | — | |
| path | std.path | ✅ | — | |
| path/filepath | std.filepath | ✅ | — | |
| plugin | （缺失） | ❌ | — | |
| runtime | （缺失） | ❌ | — | |
| syscall | （缺失） | ❌ | — | |
| unicode | std.unicode.* | ✅ | — | utf8/utf16/utf32 |
| unicode/utf16 | std.unicode.utf16 | ✅ | — | |
| unicode/utf8 | std.unicode.utf8 | ✅ | — | |
| unicode/utf32 | std.unicode.utf32 | ✅ | — | |
| unsafe | （缺失） | ❌ | — | |
| embed | （缺失） | ❌ | — | |

---

## 十三、axlang 扩展模块（无对标 Go 包，属 axlang 自有）

| axlang 模块 | 状态 | 优先级 | 备注 |
|---|---|---|---|
| std.locale | ✅ | — | 本地化 |
| std.regexp | ✅ | — | 纯 ax 正则 |
| std.iter | ✅ | — | 迭代器 |
| std.net.socket | ✅ | — | TCP Socket |
| std.assert | ✅ | — | 测试断言 |
| std.alloc | ✅ | — | 自定义分配器 |
| std.chan | ✅ | — | 通道原语 |
| std.async | ✅ | — | Future 句柄 |
| std.future | ✅ | — | Future 结果读取 |

---

## 当前优先级补全计划

| 阶段 | 模块 | 对应 Go 包 | 状态 |
|---|---|---|---|
| P0 | std.context | context | ✅ 语义级迁移完成（v4：timerCtx 继承 cancelCtx 类，可空类型 Channel?/object?/Context?，接口方法分号，override 放在返回类型前，字段访问先拷贝到局部变量再判空）；`std_semantic_migration_wip.patch` 已重新生成（1672 行），不入树、不推送 |
| P0 | std.io.fs | io/fs | ✅ 语义级迁移完成（"\x00"→"\0"、无 new 关键字、接口方法分号，override 放在返回类型前、DirEntry 扁平类、exists/isDir 返回 int 非 bool、可空类型 File?/FileInfo?/FSFile?）；`std_semantic_migration_wip.patch` 已重新生成（1672 行），不入树、不推送 |
| P1 | std.container.heap | container/heap | ✅ 已实现 |
| P1 | std.container.list | container/list | ✅ v11 语义迁移完成，编译通过（无 new 关键字、可空类型、Element? 可空化、move 追踪复活模式） |
| P1 | std.container.ring | container/ring | ✅ v2 语义迁移完成，编译通过（构造器调用 Ring()、move 回读复活模式已验证） |
| P1 | std.html.template | html/template | ✅ 已实现（14 用例测试全 PASS） |
| P2 | std.crypto.cipher | crypto/cipher | ✅ 已实现（Block 接口、CBC/CTR/CFB/OFB 模式、XOR 辅助） |
| P2 | std.crypto.subtle | crypto/subtle | ✅ 已实现（纯 ax，ConstantTimeCompare / ConstantTimeEq / ConstantTimeByteEq / ConstantTimeLessOrEq / ConstantTimeCopy） |
| P2 | std.net.mail | net/mail | ✅ 已实现（Address/Message 类、地址解析格式化） |
| P2 | std.net.smtp | net/smtp | ✅ 已实现（Client 类、dial/send 便捷函数，依赖 std.net.socket 和 std.net.mail） |
| P2 | std.compress.lzw | compress/lzw | ✅ 已实现（LZW 变长字典压缩/解缩压，纯 ax） |
| P3 | std.math.cmplx | math/cmplx | ✅ 已实现 |
| P3 | std.mime.* | mime / multipart / quotedprintable | ✅ 已实现 |

---

## 进度统计（自动核对用）

- Go 标准库包总数（以上列出）：约 140+
- axlang 已实现 ✅：约 71 个模块
- axlang stub ⚠️：2 个（tar、zip）
- axlang 缺失 ❌：约 47+ 个
- axlang 部分 △：约 6 个
- axlang 内建 —：8 个（fmt/maps/reflect/sort/unique 等，无 axc/std 源码）

> 注：以上统计需与 `rust/src/sema/mod.rs` 的 `STDLIB_MODULES` 计数及 `docs/STDLIB-ACTUAL.md` 概览表保持一致。当前 STDLIB_MODULES 计数为 75。
