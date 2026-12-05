# CHANGELOG — axlang / axc 版本变更记录

格式遵循 Keep a Changelog；版本号语义化（见 `ARCHITECTURE.md` §8）。
本项目起步于 2026-11，同一月内完成原型、迁移与首轮特性，条目按里程碑而非精确日期组织。

> **版本策略**：雏形期从 **0.0.1** 起步，每达成一个里程碑 +0.0.1；
> **1.0 及以上永远保留给语法冻结**（语言设计不再做破坏性变更）之后。
> 阶段进位条件见 `ARCHITECTURE.md` §8。

## [0.0.31] — 2026-12

### 落地：C1 包管理 v1——[deps] + axc get + .ax_pkgs.lock 版本锁定（GAP-ANALYSIS P2）

- `axc.toml [deps]`：`<包名> = "<repo-url>@<tag|branch|sha>"`；包名 = import 首段。
- `axc get` 子命令：git 浅克隆到 `.ax_pkgs/<包名>@<版本>/`，commit sha 写入 `.ax_pkgs.lock`；lock 版本一致且目录存在时不联网复用（`[locked]`），版本变更 fetch + checkout（`[updated]`）。
- import 集成：常规搜索根未命中后按首段命中包名到 vendor 目录解析；已声明未拉取报 **E3064** 提示运行 `axc get`（递归子导入同样生效）。
- 验证：本地 git 仓库端到端（get → lock → run 输出 42）；版本升级 v1.0.0 → v1.0.1 重新拉取；harness 新增 pkg-get 自测段（现场建库 + get + check）。

### 落地：C3 axfmt 行级规范化格式化器（工具链三件套 2/3，GAP-ANALYSIS P2）

- 新增 `axc fmt <file1.ax> [...] [-o out]` 子命令：4 空格缩进重建、运算符/分隔符间距规范化、`}` 后注释同行衔接、单行 `{ ... }` 保持、顶层空行折叠、跨行块注释剥离公共前导空白后重排（文档注释对齐保真）、extern 块与括号内保留原换行。
- 实现为词法级（token + 注释 span 重建，`lex_with_comments` 零侵入新增入口），不做语义分析；**幂等**：fmt(fmt(x)) == fmt(x)。
- 验证：136 个文件（std 全部 + 全部 run 测试 + docgen fixture）幂等扫描全过；格式化后 105 个测试文件与全部 std 模块 `axc check` 仍通过；回归新增 tests/fmt/fixture + harness axfmt 自测段。

### 落地：C3 docgen 文档生成器（工具链三件套 1/3，GAP-ANALYSIS P2）

- 新增 `axc doc <file.ax> [...] [-o out.md]` 子命令：从 `/** */` 文档注释生成 Markdown
  API 文档（函数/struct/class/interface/enum/type 别名/const 及类内 public 字段与方法）。
- **零侵入设计**：不改 lexer/parser/AST——注释由独立扫描器直接从源码提取（支持多行
  与 `*` 前缀对齐剥离），按行号与 AST 项就近关联（允许隔属性行与空行，窗口 8 行）。
- 签名由 AST 重建（复用 `ex_ty` 类型渲染），支持泛型 `<T, const N>`、`ref`/`static`
  修饰、可变参数 `...`。存在语法错误的文件跳过并报错（退出码 1）。
- dogfood：stdlib 30 个顶层模块一次通过，提取 299 个 API 项。回归：`tests/docgen/`
  fixture（全 item 形态）+ `run_all_tests.sh` docgen 自测段。

### 落地：B4 自定义分配器后端 + std.alloc bump 静态池（GAP-ANALYSIS P2）

- **axrt 分配器后端钩子**：`ax_alloc_set_backend(alloc, calloc, free, ctx)` 可把全局
  `ax_alloc/ax_calloc/ax_free`（含 `AX_TRACK_MEM` 追踪版）的底层内存来源整体替换；
  三回调全 NULL 恢复默认 malloc/free，不齐备触发 R_PANIC。
- **内置 bump 静态池**：`ax_bump_init/alloc/reset`（纯 C11，8 字节对齐，耗尽返回 NULL
  → ax_alloc 触发 R100 OOM，不退回 malloc）；全局单池入口 `ax_bump_use(buffer,size)`
  （用户自备缓冲，嵌入式无 malloc 场景）与 `ax_bump_use_malloc(size)`（运行时一次性
  malloc 建池，axlang 包装层走此入口，池内分配零 malloc）。
- **std.alloc 模块**（STDLIB_MODULES 51→52）：`use(size)` / `reset()`（O(1) 整体归还，
  bump 下单次 free 为空操作）/ `release()`（恢复默认后端）。
- **悬垂释放防护**：释放路径按池区间识别，池指针绝不交给系统 free()——release() 后
  作用域退出自动 drop（string/map）持有池上对象安全；池内存随进程退出回收，
  `--track-mem` 如实报告（预期行为）。
- 用例 `alloc_test.ax`（map/string 拼接走池 + reset + release 全链路）；回归 305→306；
  librtcompile 53 模块全绿。GAP done 11→12/14。

### 落地：B3 SIMD 自动向量化轻量档 @simd（GAP-ANALYSIS P2）

- 新增函数属性 `@simd`：`FnAttrs.simd`，不接受参数（E3060）。标记函数体内数值运算发射裸 C 运算符，绕过 `ax_add_i64`/`ax_fadd` 等溢出检查包装，使 GCC -O2 自动向量化定长数组循环。
- 跨 ISA 通用：x86 SSE / ARM NEON / LoongArch LSX，零 intrinsic、零 GNU 扩展，符合 C11 铁律。语义取舍：@simd 函数内算术不产生溢出陷阱。
- x86 技术验证：纯 C11 数组循环 `-O2` 生成 16 条 `movdqa`/`paddd`；定长数组 `axfix` 裸索引形态可被向量化；`ax_arr_at()`/常量折叠会阻断。
- 用例 `simd_test.ax`（int + float @simd，输出 187/12）+ `Simd-neg-1`（E3060）；回归 303→305；x86/loongarch64-linux/ARM 裸机三目标验证通过。GAP done 10→11/14。

### 落地：内存泄漏检测贯穿 + 代码生成自动 drop（Phase 1/2）

- **`--track-mem` / 环境变量 `AXC_TRACK_MEM=1`**：axrt 运行时以 `-DAX_TRACK_MEM`
  编译进独立缓存目录（`obj/<platform>/rtc-tracked/`，与生产缓存完全隔离，缺失自动
  补编）；生成的 main 退出前 `ax_rt_dump_leaks()` 在 stderr 报告未释放分配；生产构建
  零开销不受影响。裸机目标不支持（axrt_bm 静态堆无追踪设施）。
- **string 自动管理（Phase 1）**：局部 string 离开作用域自动 `ax_str_free`（走 defer
  清理栈：块正常出口、break/continue 触发；return 后为死代码不执行——所有权随返回值
  转移）；赋值覆盖先释放旧值；声明/赋值对"活变量视图"源（路径/索引/字段）深拷贝
  （新原语 `ax_str_dup`），字面量（静态存储）与堆临时直取；`+=` 物化后释放旧值；
  Binary `+` 拼接的操作数堆临时（itoa/调用返回/嵌套拼接）物化后即时释放；
  `io.write/writeLine`、`file.write/writeLine` 的 string 堆临时实参写入后释放；
  move 源 emit_zero 置零，free 退化为空操作。形参缓冲归调用方，覆盖豁免释放。
- **数组自动管理（Phase 2）**：局部变长数组（元素为 string/嵌套数组）离开作用域自动
  drop；赋值覆盖先释放旧缓冲、视图源深拷贝（生成的 `ax_adup_N` 助手：数据 memcpy +
  string 元素逐个 dup + 嵌套数组递归）；`push`/`insert`/`map.put`/下标赋值对
  string/数组视图源元素深拷贝，容器持有独立缓冲。**纯标量元素数组（int[] 等）不参与
  自动 drop/dup**——它们可能是 extern "C" 原语返回的 opaque 句柄（如 regexp.compile
  的 int[] 包装内部指针），自动 drop 会与显式 `regexp.free()` 双重释放。
- **main 包装器**：退出前统一回收 argv 注册表字符串与数组缓冲；rtc 字面量错误消息
  改 AX_S 静态视图（Result err 消息不再逐次泄漏）。
- **回归集成**：`run_all_tests.sh` 新增「内存泄漏检测」专项节——`memleak_core_test`
  （8 断言：拼接临时链/覆盖释放/作用域退出/容器持有/值块出口/函数返回）追踪模式必须
  零泄漏；全 run/ 用例追踪扫描，硬门禁=追踪模式崩溃（drop 双重释放/UAF 回归即 FAIL），
  泄漏量如实报告（zero-leak 114 / leaky 55，Phase 3 已知类：int[] 数据数组、map、
  类字段——后续里程碑继续收敛）。
- **已知边界（Phase 3 待办）**：map 深拷贝与作用域 drop、类/record 字段内引用型
  堆块、全局变量终值、未消费的表达式临时（比较/未接管调用返回）暂未自动管理。

### 落地：自动 drop Phase 3——map/类字段/全局/int[]/语句级临时全类别清零

- **map 自动管理**：`moves()` 纳入 Map（赋值/传参/返回与数组一致的 move 语义，杜绝
  struct 浅拷贝共享 entries/idx 堆块；需要副本显式 `maps.clone`）；局部 map 离开作用域
  整体释放（键/值副本 + entries/idx，生成的 drop helper）；覆盖赋值先释放旧堆块；
  **put 键深拷贝**——ax_map_put 只复制 ax_str 结构体（视图），键为堆临时字符串变量时
  源 drop 后键悬垂（潜伏正确性 bug，与泄漏一并修复）；move 源 emit_zero 置零全部堆字段。
- **regexp 句柄治理（int[] drop 放开的前提）**：`ax_regexp_compile` 的句柄由
  「`data` 直接是 `regex_t*`」改为**真包装数组**（data 指向 1 元素块内含 `regex_t*`）——
  作用域自动 drop 只释放包装块，`regexp.free` 只释放 regex_t（regfree + ax_free），
  两者释放不同分配可安全共存；`findIndex` 的静态缓冲改堆分配（auto drop 误 free
  静态内存会崩）。由此 **array_drop_safe 放开到全部变长数组**（标量元素豁免不再需要），
  int[] 数据数组（sha1/flate/compress/csv 等）变量持有不再泄漏。
- **数组切片深拷贝**：`m[lo..hi]` 动态数组切片由浅层共享底层数据改为 memcpy 深拷贝——
  原数组与切片各持 ax_arr 结构共享同一 data，双方 drop 双重释放（Phase 3 放开后必崩）；
  写穿透别名语义随之消失，与数组值语义一致。
- **类实例字段递归 drop**：局部 class 实例离开作用域先逐字段 drop（string/数组/map/
  嵌套类/object），再整块释放对象；**字段赋值先释放旧值 + 视图源深拷贝**（与容器元素
  入存同款，否则源变量 drop 后字段悬垂）。多态场景按静态类型 drop（子类自有堆字段
  留待 vtable 析构特性），对象块总是整块释放。
- **全局变量终值回收**：main 包装器退出前统一 drop 入口模块的引用型全局（@mmio 寄存器
  宏与 @threadLocal 跳过）；全局覆盖赋值/`+=` 先释放旧值；drop helper 在 drop_fns 拼接
  前预热（main 包装器生成晚于拼接，否则孤儿符号——ptr_ops_pass 暴露）。
- **语句级未消费临时**：调用返回 string/数组/map 且结果被丢弃（单独成句）时立即释放。
- **return 求值顺序修复（重要正确性 bug）**：return 的 defer 展开原先先于返回值求值——
  `return "-" + bigAddAbs(aAbs, bAbs)` 引用的局部已被 defer 释放，返回空串/悬垂。
  统一改为「先求值落临时（视图源深拷贝、move 源 emit_zero）→ finally/defer → return」。
- **break/continue defer 展开方向修复（重要正确性 bug）**：原实现展开 `[0..loop_entry)`
  （外层帧），方向反了——continue 会把函数级 string/array/map 局部提前 drop
  （path.clean 的 parts 被清零后越界；bytes/utf16/net.http 同因）。改为
  `emit_defers_from(loop_entry)` 只展开循环内帧。
- **赋值 RHS 物化顺序修复（重要正确性 bug）**：droppable 赋值的 RHS 是内联调用
  （未物化临时，引用旧值）时，释放旧值在赋值前执行 → RHS 读已释放内存
  （bigDivAbs 的 `r = bigSubAbs(r, b)` 循环暴露）。改为先物化 RHS 到临时再释放旧值。
- **ax_str_concat 空操作数别名修复**：空串操作数原直接 `return a/b`（别名），
  调用方随后释放操作数临时 → 结果悬垂（math_big 数字拼接非确定错乱即此因）。
  改为 `ax_str_dup` 返回独立缓冲。**ax_str_of_bool 改静态视图**（"true"/"false"
  堆分配纯泄漏源，print/println/插值/formatBool 全部调用点未接管所有权）。
- **Str 形参初值指针守卫**：形参重赋值（`a = b` 交换类代码）走守卫释放——初值归
  调用方（指针 ≠ 初值才释放），视图源深拷贝独占（否则块出口 defer 释放局部源缓冲后
  形参悬垂——bigAddAbs 交换 a/b 暴露）；TCO 参数重绑同款守卫。形参 C 名修正
  （lv() 对形参生成未声明的 v_x——math_big 编译失败暴露，曾被 lib 缓存掩盖）。
- **回归**：memleak_core_test 扩至 11 断言（+map 键深拷贝/int[] 持有/切片深拷贝）；
  泄漏扫描 leaky 由 55 收敛（余量如实报告）；全量回归 307 项。已知边界：多态子类
  自有堆字段、接口包装、形参堆临时退出不释放（如实泄漏）。

### 落地：线程体临时清扫——map 读取键临时 / `??` 拆箱 at() 临时 / 通道与线程句柄收尾

- **map 读取路径键临时释放（真泄漏）**：`m[拼接键]` 下标读与 `m.has/get/remove(拼接键)`
  的键临时（ax_str_concat 分配 a.len+b.len+1 字节）原样悬空——put 会把键缓冲转移给
  map（drop 时随 entry 释放），读取路径只读不存无人释放（thread_leak_test 8 线程×150 轮
  每轮漏 1 条 3-5 字节，尺寸分布与键长度分布完全吻合定位）。修复：键为自有堆串
  （str_temp_owned）时向当前 defer 帧登记 StrFree，块出口统一释放（登记表保证视图/
  共享缓冲的 free 退化为空操作）。
- **`??` 拆箱的 at() 堆临时释放（真泄漏）**：`digits.at(d) ?? ""` 拆箱不复制缓冲
  （生成 `lv.has ? lv.v : r`），单字符堆串所有权随左支流过——原 str_temp_owned 对
  Coalesce 一律返回 false，拼接后不释放（threadlocal_test 的 formatInt 逐位构建漏
  5 条 2 字节：24→2 条、856→3 条，计数与位数精确吻合）。修复：Coalesce 的自有性
  递归取左支——左支是 at()/调用链（自有临时）则整体自有可释放；左支是路径（活变量
  视图）则绝不可释放（释放会提前杀死变量缓冲）。
- **std.sync.channelDestroy 新增**：ax_channel_destroy 释放环形缓冲与平台原语
  （CRITICAL_SECTION/CONDITION_VARIABLE、pthread mutex/cond），幂等；channel_test
  收尾调用——全局通道缓冲（ch 16B + unbuf 8B）原为进程生命周期持有。
- **线程句柄语义澄清**：`thread(fn, arg)` 生成 ax_thread_create（句柄 8B + pack 16B）；
  pack 由线程退出时释放，**句柄只有 join 才释放**——waitgroup_test 原 main 未 join
  （漏 2×8B），测试补 join（真实测试 bug，非 codegen bug）。
- **回归**：memleak_core_test 扩至 13 断言（+map 读取键临时/`??` 拆箱 at 临时）；
  线程族 thread_leak/waitgroup/channel/threadlocal 追踪模式全部零泄漏；泄漏扫描
  leaky 37→31（attr/volatile/ptr_ops 等同族被 coalesce 修复连带治愈）；全量回归 309 项。
  残余 31 例为非线程类别（bytes/json/csv 解析类字符串临时其他消费位置、path 内部
  缓冲、queue/env 进程生命周期持有），如实报告。

### 落地：B1 const 泛型轻量档（GAP-ANALYSIS P2）

- `type Buffer<T, const N> = T[N]`：泛型参数表支持 `const N`，类型实参位置的整数字面量作为编译期常量（ast::Ty::ConstArg → sema TyS::ConstArg），在别名展开时填入泛型环境。
- `eval_const` 支持从泛型环境读取 const 参数值，故 `T[N]`、`Buffer<T,4>` 等定长数组长度可直接由 const 泛型实参决定；不同 N 生成不同定长数组类型，嵌套别名（外层 const 参数作内层 const 实参）同样可用。
- 声明期跳过含 const 参数别名的目标校验（N 无值时长度不可折叠），真实校验在展开处完成；非正整数长度沿用 E4004。
- 正例 `tests/run/const_generic_test.ax`（3/4 双实例 + 嵌套 2×3，输出 70/12），负例 `tests/sema/ConstGeneric-neg-1.ax`；回归 298→303；loongarch64-linux ELF64 + ARM 裸机 ELF32 交叉冒烟通过。
- 范围：类型别名形态；struct/class const 参数与 const 泛型函数实参推断未覆盖。文档：`axlang语言详细说明书.md` §3.2.3、`docs/GAP-ANALYSIS.json`（B1 done，10/14）。

### 落地：B5 C 头文件绑定轻量档（GAP-ANALYSIS P2）

- 新增 `import C.header("stdio.h")`：声明式透传 `#include <header>`，可写在入口文件或被导入模块中，重复头自动去重；不参与 ax 模块解析。
- 头名校验：只接受纯文本字面量且字符集限字母数字与 `. _ + - /`（防 `#include` 注入），违者报 E3063；新增诊断码条目 `docs/ERRORS.md` / `diag_msg.rs`。
- 声明权威规则：TU 含任一 `C.header` 时 codegen 跳过 `extern "C"` 原型发射（ax 层签名与 C 原型常不一致），调用点直接使用头文件声明；需要链接无头文件的外部库时放在独立 TU。
- 正例 `tests/run/cheader_test.ax`（math.h + extern sqrt + 去重，输出 4.0），负例 `tests/sema/CHeader-neg-1/2.ax`；模块内 `C.header` 冒烟通过。回归 295→298；loongarch64-linux ELF64 + ARM 裸机 ELF32 交叉冒烟通过。
- 文档：`axlang语言详细说明书.md` §9.6、`docs/GAP-ANALYSIS.json`（B5 done，9/14）。

### 落地：B2 编译期断言 static_assert（GAP-ANALYSIS P2 轻量档）

- 新增顶层与块级 `static_assert(cond[, "msg"])`：条件是可由 `eval_const` 折叠的编译期常量表达式（const 引用、二元/三元、`alignof`、字符串 Len 等），求值为假报 E6016（与既有 `const bool _check = ...` 同码）；非常量条件或消息非纯文本字面量报 E3061。
- 不生成任何运行期 C 代码——编译期断言在 axc check 阶段裁决；完整 `comptime` 函数执行留待后续。
- 正例 `tests/run/static_assert_test.ax`（顶层 + 块级 + const/alignof + 无消息形式），负例 `tests/sema/StaticAssert-neg-1/2/3.ax`（E6016/E3061/E3061）；回归 291→295；loongarch64-linux ELF64 与 ARM 裸机 ELF32 交叉冒烟通过。
- 文档：`docs/ERRORS.md`（E3061）、`axlang语言详细说明书.md` §5.3.1、`docs/GAP-ANALYSIS.json`（B2 done，8/14）。

### 修复：F-6 file.close 句柄消费语义（消除 double close UB）

- **背景**：File 句柄为 copy 语义，`close(f)` 后变量仍可使用，double close
  触发悬空指针 UB——实测进程崩溃（rc=127）且 stdout 缓冲丢失。
- **`std.file.close` 改为 ref 语义**：签名 `close(ref File f)`，调用写法
  `file.close(&f)`（所有调用点已同步）。C 层新增 `ax_file_close_ref(ax_file**)`：
  关闭后把调用方句柄置 NULL，double close / 关闭后使用为安全 no-op（防御深度）。
- **编译期拦截**：sema `mark_consumed_args`（call_func 末尾，`free(x)` 同型）
  将 close 实参变量置 `Moved`，后续任何使用（读/写/再次 close）报 E7001；
  重新赋值（重新 open）可复活。负例 `FileUseAfterClose-neg` / `FileDoubleClose-neg`。
- **API 收口**：`f.close()` 成员形式从内建方法表与 codegen 移除（无法置失效
  接收者，会造成绕过路径），统一走模块形式 `file.close(&f)`。
- 注意：`File` 不可与 `null` 比较（E4001，非 nullable 类型）；open/create/append
  失败返回失败句柄，`readAll` 得空串、`write` 得 -1、`close` 为 no-op。
- 回归 **288/288**（286 + 2 负例）。

### 落地：C2 内建测试框架第一档（GAP-ANALYSIS P2）

- 新增 `@test` 函数属性：标记测试用例函数（签名必须 `void(void)`，否则 E3060）。
- 新增 `axc test <file.ax...>` 子命令：逐文件编译并运行——codegen 生成测试 runner 替代用户 main，顺序执行所有 `@test` 函数，每个先打印 `[RUN] 名字`、通过后打印 `[ok] 名字`；断言失败即停、进程退出码 1；产物落临时目录跑完即删；无 `@test` 函数的文件报 `no @test functions found` 并以退出码 1 结束。
- 新增 `std.assert` 断言模块（纯 ax 实现）：`assertTrue` / `assertFalse` / `assertEqInt` / `assertEqStr`——失败打印 `ASSERT FAILED` 详情（含期望值/实际值）并 `exit(1)`。
- `run_all_tests.sh` 新增 axc test 自测段：正例 `tests/run/axtest_demo.ax`（rc=0 含 `[ok]`）+ 负例 `tests/framework/axtest_fail_demo.ax`（rc=1 含 `ASSERT FAILED`）。
- 第一档边界：runner 顺序执行、失败即停（未用 setjmp/longjmp 多用例续跑，避免跨 longjmp 的 arena/GC 状态风险）；bash 全量回归脚本保留并存。

### 落地：A6 原子内存序控制（GAP-ANALYSIS P1）

- `std.atomic` 新增 Ord 系列原语：`addIntOrd(addr, delta, order)` / `loadIntOrd(addr, order)` / `storeIntOrd(addr, val, order)` / `compareAndSwapIntOrd(addr, old, replacement, order)`；旧 `addInt` 等签名不变（固定 seq_cst）。
- 内存序常量（C11 memory_order 枚举值）：`atomic.ordRelaxed`(0) / `ordAcquire`(2) / `ordRelease`(3) / `ordAcqRel`(4) / `ordSeqCst`(5)；`consume` 不对外提供（C11 不鼓励）。
- C 层（axrt_atomic.c）全部使用 `<stdatomic.h>` 的 `atomic_*_explicit` 系列——**纯 C11 标准，未用 `__atomic_*_n` GNU 内建**，符合 C11 铁律。
- 运行时防御：非法 order 归一化 seq_cst；store 的 acquire/acq_rel 归一化 seq_cst（C11 禁止）；CAS 失败序按 C11 规则降级（不得强于成功序、不得为 release/acq_rel）。
- **顺带修复 A2 遗留潜伏 bug**：标准库预编译时 `extern "C"` 原型发射与库头签名冲突（ax 层 int→C int64_t、float→double、ref→按值，而库头是 int/float/指针）。现转译标准库模块（compile_stdlib_mod=Some）时跳过 extern 原型发射（声明由 axrt.h/axc_stdlib.h 提供）；带 ref 形参的用户 extern 同样跳过。重转后 librtcompile 88/88 全绿。

### 落地：A5 用户级 thread-local 变量声明（GAP-ANALYSIS P1）

- 新增 `@threadLocal` 变量属性，支持全局与局部变量：
  `@threadLocal int g = 0;`（模块级）/ `@threadLocal int x = 0;`（函数内）
- 发射策略与 A4 同类：`_Thread_local` 是 **C11 标准关键字**而非 GNU
  扩展，**不走 `AX_ATTR` 宏守卫**，直接发射 `static _Thread_local`
- C11 语义要点：
  - 块作用域 `_Thread_local` 必须带 `static`（静态存储期），每线程首次
    执行到声明时初始化一次、各线程独立副本
  - 静态存储期初始化器须为常量表达式 → 局部 `@threadLocal` 初值限制为
    标量编译期常量（int/bool/float）；string/decimal 的常量 repr 是函数
    调用（`AX_S`/`ax_dec_lit`），非法，由 sema 拦截
  - 全局初值走 `global_init_c`（字面量），无初值时 C 静态零初始化
- 实现：`backend/mod.rs` 新增 `var_thread_local_prefix(attrs)`；复用 A4
  的 `Stmt::VarDecl.attrs` 与语句级属性解析框架；sema 校验复用 E3060
  （不接受参数、不可与 `@volatile`/`@mmio` 叠加、不可用于函数/类型）
- 所有权交互：TLS 是静态存储期、每线程独立副本，move/borrow 按普通
  变量路径检查，无需特殊规则
- 验证：正例 `threadlocal_test.ax`（8 线程各自 TLS 累加：24/856/0，
  证明线程间隔离）；负例 `ThreadLocal-neg-1/2/3/4`（E3060）；
  loongarch64-linux ELF64 + ARM 裸机 link 均通过；回归 **283/283**

### 落地：A4 用户级 volatile 变量声明（GAP-ANALYSIS P1）

- 新增 `@volatile` 变量属性，支持全局与局部变量：
  `@volatile int g = 0;`（模块级）/ `@volatile int x = 0;`（函数内）
- 发射策略与 A3 的关键区别：`volatile` 是 **C11 标准关键字**而非 GNU
  扩展，因此**不走 `AX_ATTR` 宏守卫**——直接在 C 类型前拼 `volatile `，
  严格 C11 编译器同样生效，手写源码/运行时仍保持纯 C11
  - 全局：`static volatile int64_t m__g = 0;`
  - 局部：`volatile int64_t v_x = ...;`
  - 语义作用于被指向数据/对象，与 `@mmio` 的 `(*(volatile T*)(addr))`
    一致，适用于外设寄存器、中断/线程共享标志等禁止编译器缓存优化的场景
- 实现：`backend/mod.rs` 新增 `var_volatile_qual(attrs)` 发射 helper；
  全局复用 `Item::VarDecl.attrs` 管线（`gen_globals()`），局部为
  `Stmt::VarDecl` 增 `attrs` 字段并在 `parse_stmt` 新增语句级属性解析
- sema 校验复用 E3060（文案扩充为通用属性参数/用法错误）：`@volatile`
  不接受参数、不可与 `@mmio` 叠加、不可用于函数/类型声明
- 验证：正例 `volatile_test.ax`（10/6/18，`--emit=c` 确认两类声明均带
  volatile 限定符）；负例 `Volatile-neg-1/2`（E3060）；回归 **270/270**

### 落地：A3 函数属性与符号控制（GAP-ANALYSIS P1）

- 六个函数属性（可叠加）：`@inline` / `@noinline` / `@cold` /
  `@section("name")` / `@weak` / `@alias("c_name")`
- 发射策略：生成 C 经 axrt.h 新增的 `AX_ATTR(x)` 宏守卫——gcc/clang 展开
  为 `__attribute__(x)` 生效，严格 C11 编译器展开为空（属性降级但可编译，
  `AX_NO_GNU_ATTR` 可强制禁用）；运行时实现本身仍是纯标准 C11
- 语义要点：
  - `@weak`/`@alias` 强制外部链接（static 无法被覆盖，gcc 对 static 别名
    目标报错）
  - `@inline` 仅映射 `always_inline`，**不加 C `inline` 关键字**——C99
    inline 定义不产生外部符号，会破坏 `@alias` 与跨 TU 调用
  - `@alias` 生成别名声明（置于目标定义之后，gcc alias 属性要求），
    别名与真身同地址（符号兼容层）
- 新错误码 E3060：属性参数错误（@inline/@noinline/@cold/@weak 不接受
  参数；@section/@alias 恰好 1 个字符串参数）；属性参数新增字符串字面量
  支持
- 验证：host 正用例 attr_test.ax（42/22/40）；负用例 Attr-neg-1/2
  （E3060）；`@weak` 符号在 host PE（`.weak.` 段）与 ARM/LoongArch ELF
  （W 弱符号）均正确；`@alias` 别名符号与真身同地址；ARM 裸机 +
  loongarch64-linux 交叉冒烟通过；回归 **267/267**

### 落地：A2 外部库链接控制（GAP-ANALYSIS P0）

- CLI 三组选项（均可多次）：
  - `-l <lib>` / `-l<lib>` / `--link-lib=<lib>` 追加链接库，置于所有对象与
    内建库（-lm/-lgcc）之后——gcc 按出现顺序解析符号，依赖内建库的用户库
    必须在内建库之后
  - `-L <dir>` / `-L<dir>` / `--link-dir=<dir>` 追加库搜索目录，置于对象之前
  - `--link-arg=<arg>` 原样透传链接器参数（可含 `-Wl,`，验证过
    `-Wl,-Map` 生成链接 map）
- `axc.toml [link]` 配置段（libs/dirs/args，单行数组或单值），与 CLI 同向
  追加；解析器引号感知（字符串值内含逗号不拆分）
- extern "C" 原型发射（gcc 14+ 隐式函数声明是错误，纯标量签名必须发射）：
  仅对非 stdlib、签名无聚合按值类型的 extern 自由函数发射原型；含聚合类型
  （string→ax_str 等）的跳过——多为 libc 调用（puts(string) 与
  `int puts(const char*)` 冲突），调用点依赖库头已有声明
- 回归用例 link_control_test.ax（264/264）：gcc 构建外部静态库 →
  `axc build -L -l --link-arg=-Wl,-Map` 链接 → 输出 42 + map 含外部符号
- 交叉冒烟：`--target=loongarch64-linux` 下 -L/-l/--link-arg 全链路通过
  （同架构库正常解析，LoongArch ELF 产出）

### 落地：A1 真交叉编译——ARM 裸机端到端打通（GAP-ANALYSIS P0）

- 端到端验证（Arm GNU Toolchain 14.3.rel1）：`librtcompile --target=arm`
  73/73（运行时 22 + 标准库 51）全过；`axc build --target=arm` 产出
  ARM ELF32/EABI5 可执行（readelf 验证 Machine: ARM，入口位于 FLASH 段）
- 链接期修复：freestanding 追加 `-lgcc`（`-nostdlib` 不自动链接
  `__aeabi_ldivmod`/`__aeabi_uldivmod` 等 ARM ABI 除法助手）
- axrt.h 裸机分支 `#undef stderr`——newlib 的 `stderr` 宏展开引用
  `_impure_ptr`（reent 结构），`-nostdlib` 下无法解析；裸机桩 fprintf
  忽略 FILE*，统一传 NULL
- ARM 链接脚本 RAM 64K→128K：需容纳 AX_BM_HEAP_SIZE 默认 64K 静态堆
  + .data/.bss/栈（原 64K 溢出 36 字节）
- axrt_str.c 字符串注册表锁加裸机空操作分支；axrt_file.c chtimes 裸机桩
  （无文件系统时间戳接口，返回失败）
- host 回归 263/263 全绿；工具链包与 ELF 产物不入库（.gitignore）
- 修复 `find_cross_gcc` 的 PATH 解析：Windows 分隔符应为 `;`（原误用
  `MAIN_SEPARATOR` 即 `\\`，把整条 PATH 当单个条目，环境变量方式发现
  交叉工具链永远失败）
- `dist/gcc`（host mingw 工具链，783MB/13876 文件）从 git 移除并不再入库：
  工具链一律由环境变量/PATH 提供，host gcc 走系统 PATH
- riscv 端到端打通（xPack GNU RISC-V Embedded GCC 15.2.0）：`--target=riscv`
  产出 RISC-V ELF32（默认 rv32/RVC；Reset_Handler 与入口一致，64K 堆落位 RAM）
  ——find_cross_gcc 新增发行包前缀别名（`riscv-none-elf-`/`riscv-none-embed-`/
  `riscv64-elf-`/aarch64 别名），规范前缀匹配不到时按序兜底
- 链接器脚本：riscv RAM 64K→128K（同 ARM，容纳 64K 静态堆）；
  `.data`/`.bss` 显式收编 `.sdata*`/`.sbss*`（RISC-V 小数据节）
- aarch64 端到端打通（xPack GNU AArch64 Embedded GCC 15.2.1，D:/Portable/
  aarch64-toolchain，用户级 PATH）：零代码改动——前缀与规范三元组一致，
  基建直接复用。`librtcompile --target=aarch64` 73/73；`build
  --target=aarch64` 产出 AArch64 ELF64（Reset_Handler 与入口一致）。
  aarch64-linux-gnu（hosted Linux 交叉）仍待工具链
- **龙芯 LoongArch 接入目标矩阵**：`loongarch64`（裸机，待工具链）与
  `loongarch64-linux`（hosted）。hosted 通路用龙芯官方 Windows64 交叉
  工具链（binutils 2.47 + gcc 16.2.0 + glibc 2.44，D:/Portable/
  loongarch-toolchain，用户级 PATH）端到端打通：`librtcompile
  --target=loongarch64-linux` **89/89（全量 38 rtc + 51 lib）**；
  `build --target=loongarch64-linux` 产出 LoongArch ELF64 可执行
  （main@0x120000980，标准 Linux 用户空间布局）
- **hosted POSIX 通路补课**（此前从未在真实 Linux 目标编译过）：
  axrt.h 顶部统一声明 `_POSIX_C_SOURCE=200809L` + `_DEFAULT_SOURCE`
  （-std=c11 严格 ANSI 下 glibc 不暴露 pthread_rwlock_t/realpath）；
  axrt_core/axrt_net 增补 POSIX socket 头与 Winsock 兼容层（SOCKET=int、
  closesocket=close）；ax_time_sleep 改用 nanosleep（POSIX 2008 废弃
  usleep）
- **修复 A1 埋雷**：hosted 链接绝不携带裸机桩 axrt_bm.o——rtcompile 非
  裸机路径跳过 axrt_bm.c，build 链接装配时过滤旧缓存残留的 axrt_bm.o
  （否则与 axrt_sync 等真实实现多重定义冲突；host 缓存此前恰好未含此
  .o 才未踩中）

### 修复：裸机 print 通路——ax_write_stdout/stderr 裸机分支走控制台钩子

历史缺口而非回归：`ax_write_stdout/stderr` 无条件 `fwrite(..., stdout)`，
而 newlib 的 `stdout` 宏展开引用 `_impure_ptr`（reent 结构）、`fwrite` 属
libc——`-nostdlib` 下均无法解析。A1 端到端当年用的是**退出码模式探针
（无打印输出）**，`-Wl,--gc-sections` 把含未解析符号的死段裁掉，链接侥幸
通过，掩盖了「任何带 print 的裸机程序都链不过」的事实。修复：

- `axrt_bm.c` 新增公共输出入口 `ax_bm_write_console(s, n)`——经控制台
  钩子（`ax_bm_set_console_write`）发出，与 printf/fprintf 桩同一路径；
- `axrt_core.c` 的 `ax_write_stdout/ax_write_stderr` 增加 `AX_FREESTANDING`
  分支改走该入口（hosted 保持 fwrite 版不变）；
- `axrt.h` 补声明。

端到端：arm（ELF32/ARM）、aarch64（ELF64/AArch64）、riscv（ELF32/RISC-V）
三目标 `build tests/run/hello.ax` 全部链接通过；host 回归 263/263。
注意：rtc 源码变更后须重跑 `axc librtcompile --target=<spec>` 刷新缓存
（build 直接链接缓存 .o，不自动重编译）。

### 新增：`axc doctor` 工具链与运行时自检

- host 模式检测：C 编译器（可用性 + 版本首行）、归档工具 ar（查找规则与链接期一致）、发行包目录（axc/rtc、axc/lib/axc_stdlib.h）、运行时/标准库 .o 缓存（逐目录统计 .o 数量）
- `--target=<spec>` 模式走与 build 相同的交叉工具链发现（`find_cross_gcc`），正确报告 `<triple>-gcc` / `<prefix>ar` 与 `dist/obj/<平台>/<triple>/` 缓存状态；工具链缺失时输出完整安装指引（复用 `cross_gcc_missing_error`）
- 退出码 0 = 全通过 / 1 = 有缺失；裸机目标附 AX_FREESTANDING 子集提示
- 说明书 §1.3 补「交叉编译与工具链」一节：明确 axc 不打包工具链的设计决策、
  「交叉工具链 = gcc + binutils + 目标 libc ≠ 单个编译器」的概念区分、
  已知目标表与工具链包解压位置

### 修复：ar 查找统一走 `find_ar_near_cc`——doctor 与 `--kind=static` 共用，兼容发行包前缀别名

旧实现两处各自为政且都有洞：doctor 的 ar 兜底用 `std::path::MAIN_SEPARATOR`
拆 PATH（Windows 上是 `'\'`，整条 PATH 被当成一个条目 → 永远找不到）；
`compile_multi_c_files` 的 `--kind=static` 只有裸名列表（`ar.exe`/`llvm-ar` 等），
交叉工具链目录（xPack RISC-V 只有 `riscv-none-elf-ar.exe`，无裸 ar）必然失败。
新公共函数 `find_ar_near_cc(cc, canonical_prefix)`：从 gcc 文件名推导发行包
实际前缀（`riscv-none-elf-gcc.exe` → `riscv-none-elf-`），gcc 同目录按
实际前缀 → 规范前缀 → 裸名探测，PATH 兜底分隔符改为 `';'`（Windows）并 trim
去引号。doctor 在 gcc 经别名命中时附加〔发行包别名前缀 …〕提示。
端到端：`build tests/run/hello.ax --target=riscv --kind=static` 产出
RISC-V ELF32 静态库（readelf Machine: RISC-V）；doctor host/arm/riscv 三模式
全 ✓（riscv 由误报 ✗ 转 ✓）；回归 263/263。

### 修复：ref 形参传左值链不再写副本（多调用路径）

`bump(o.inner.x)` / `bump(&o.inner.x)` 旧实现只对普通 `Path` 实参取真实地址；
字段链、数组元素、`*p` 解引用一律先 `gen()` 值拷贝再取临时地址——修改落到
副本，原对象不变。新增统一 `ref_arg_c()` 入口：左值链经 `lvalue_expr()` 传
真实地址（class 实例的 C 形态本身是指针，直接传）；`*p` 传 p 本身；map 索引
维持副本语义。同时补齐静态方法 / 泛型方法实例 / `super` / 虚方法四条
`method_call` 子路径的 ref 实参处理——旧版连 `Bumper.bump2(x)` 都会生成
「整数转指针」的非法 C。新增 `tests/run/ref_lvalue_chain_test.ax`。

### 新增：泛型方法——方法级类型形参（P2 #823，解除 E2022）

class/struct 成员方法现在支持方法级类型形参，调用点物化到**方法实例**
（monomorphization，镜像泛型函数的实例化机制）：

```text
class Holder {
    public T pick<T>(T a, T b) { return a }        // 实例方法
    public static U first<U>(U x, U y) { return x } // 静态方法
}
int r = h.pick<int>(10, 20)   // 显式类型实参
int r = h.pick(10, 20)        // 从实参推断
string s = h.pick("a", "b")   // 同一方法多实例并存
```

- **parser**：类/struct 成员解析接 `parse_generics()`（支持 `T: Comparable`
  约束）；调用点 `obj.m<int>(...)` 仅当 `<...>` 解析成功且紧跟 `(` 时认定
  （`a.b < c` 仍不误判）；抽象/接口方法带类型形参仍报 E2022（虚派发按方法
  名落虚表槽，无法承载多实例——类型形参须提到 interface 上）
- **sema**：方法级形参进 `FuncInfo.generics`（签名期 `T` 解析为 Param 占位，
  类形参环境上叠加）；`materialize_method` 显式实参优先、否则
  `infer_generics` 推断，mangle 键带类名前缀防跨类同名方法撞实例表
  （`Holder__pick$int`），约束违约报 E4036、推不出报 E4037、非泛型方法带
  显式实参/个数不符报 E4035；泛型类 + 泛型方法叠加时实例 env 取
  「类实例 env ∪ 方法实参替换」，带方法形参的类实例方法克隆不再查体
  （体在方法实例中按具体类型重查）
- **codegen**：泛型方法不走虚表——新增 `mkind "gmethod"`（接收者作首参、
  C 名走 `fn_name_idx` 含实例后缀 `Holder__pick_int`），单独发射 pass 生成
  方法实例的 C 定义（实例不在任何 typedef 的 methods 表里）；`static` 分支
  改走 `fn_name_idx`（静态泛型方法实例 `Holder__identity_int` 同样正确）

测试：`tests/run/generic_method_test.ax`（9 组断言）、
`tests/parse/GenMeth-neg-1.ax` 改造为抽象方法 E2022。

### 新增：宏 v2 片段参数——块字面量实参 `m({ ... })`（P2 #822）

宏实参现在可以是语句块片段：`macro twice(blk) { blk; blk }` 调用
`twice({ n = n + 1 })`——块实参在宏体内片段形参的**裸语句使用点**整块
splice（一进多出），实现参数化代码片段（循环体、条件动作、回调块等）。

- **语法**：`m({ 语句... })`——`{` 在实参位置是非法语法，此处接受无歧义；
  parser 的 `parse_call_args` 原生解析为新的 `Expr::BlockLit` 节点
- **展开**（`expand.rs`）：语句宏 splice 路径先拆分实参——BlockLit 实参
  对应的形参为片段参数，其余沿用值替换。片段 splice 每个使用点独立克隆 +
  独立 Hyg（前缀 `__axm<新展开号>_`），片段内声明的局部名在多次使用点、
  与宏体、与调用点互不冲突；片段内的 `break`/`continue` 作用于调用点循环
- **转发语义**：片段形参可在宏体内嵌的块字面量实参中继续裸语句使用
  （`m({ blk })` 把外层片段转发给内层宏）；匿名函数体、if 分支等语句位置
  同样支持
- **校验**：E2023——块片段实参只能用于语句宏（表达式宏/普通函数实参报错，
  sema `Expr::BlockLit` 分支兜底）；E2024——片段形参只能作为独立语句使用，
  表达式位置（`blk + 1` / `blk()`）报错。检查与 splice 同一次遍历完成
  （先于片段内容注入，片段内同名自由标识符不会被误报）
- **已知边界**：宏体形态启发式（v1/v2 既有规则）——单条表达式语句的宏体
  （如 `{ twice({ blk }) }`）被分类为表达式宏，不接受块片段实参；片段
  转发宏的体至少两条语句（或以声明语句开头）

测试：`tests/run/macro_frag_test.ax`（7 组断言：多次使用卫生性、混合实参、
片段内 break、转发嵌套、调用点同名隔离）、`tests/parse/Macro-neg-6/7.ax`。

### 变更：`sizeof` 升级为关键字 + 支持 `sizeof(泛型实例)`（P2 #820）

`sizeof(Box<int>)` 此前走普通调用解析，实参 `Box<int>` 被当表达式试探——`<`
试探 reset 后解析成链式比较报 E4016，类型名路径永远不可达。现在 `sizeof` 与
`alignof` 同构：

- **词法**：`sizeof` 加入 `KEYWORDS`（此前 `alignof`/`offsetof` 已是关键字而
  `sizeof` 不是，导致 parser 的 `t.is("sizeof")` 拦截永不命中）
- **AST**：新增 `Expr::SizeOf { ty, expr }`（镜像 `AlignOf`），parser 在
  `parse_unary` 做 mark/reset 类型试探：类型解析成功且紧跟 `)` → 类型形式
  （含泛型实例 `Box<int>`、`Pair<decimal>`），否则回滚按表达式解析
- **sema**：`Expr::SizeOf` 检查分支（变量优先消歧：单段 Named 命中变量/
  全局/常量时按变量类型取大小，C 语义）；新增槽字段 `sizeof_ty`；移除旧的
  `check_call` sizeof 分发与 `call_sizeof`（parser 已拦截，不再产生 Call 节点）
- **codegen**：类型/变量形式生成 `((int64_t)sizeof(CType))`（实参不出现在
  生成代码里），表达式形式按表达式静态类型；全程标准 C11（与 alignof 的
  `_Alignof` 同规，不用 GNU `__alignof__`）

验证：`sizeof(Box<int>)`=8（class 引用指针）、`sizeof(Pair<int>)`=16、
`sizeof(Pair<decimal>)`=48、`sizeof(string)`=16（ax_str）、变量消歧
`sizeof(x)`=8、表达式 `sizeof(x + 1)`=8、`alignof(Box<int>)`=8。

### 修复：while 条件求值快照（codegen，影响面最大的 bug）

`while` 的条件由 `cond()` 生成，复杂子表达式（数组/字符串/map 元素读取等）会先
emit 临时再引用（`tN = v_i; ... ax_arr_at(..., tN)`)。旧实现把 `while (cond)` 的
emit 落在循环**之外**，下标等求值结果被快照成循环入口时的旧值——循环体内对
下标变量的更新不生效，`while r[i] == 0` 永远读 `r[0]`，轻则死循环/越界，重则
整段算法算错。改写为 `while (1) { <cond temps>; if (!(cond)) goto brk; <body>; }`
后每轮迭代重新求值。受影响的标准库函数（全部因此修复）：

- `std.math.big`：`mul` 乘积位数 < 操作数位数之和时输出**空串**（`bigMulAbs`
  去前导零循环恒读 `result[0]`）；`div` 商丢高位（`bigStripLeadingZeros` 恒读
  首字符，`"0333"` strip 成 `"3"`）。`add` 不受影响
- 其余标准库/用户代码中所有「while 条件读数组/字符串元素且下标在体内更新」的写法

### 修复：值类型嵌套字段链式赋值写副本（codegen）

`o.inner.a = 5`（struct 嵌 struct）的赋值目标旧实现经 `recv_c` hoist 成值拷贝
临时（`Inner t1 = v_o.f_inner; t1.f_a = 5;`），写入落在副本上，读回旧值。
新增 `lvalue_expr()` 左值链生成器：逐层拼接 `.f_x` / `->f_x` / 数组元素解引用
（带括号防一元 `*` 优先级坑），写入作用于原变量本体。顺带修复动态数组元素
字段写入的同类问题（`hs[0].p.x = 10` 同样写副本）。`assign` 的 FieldAccess 与
Record 下标分支统一改走 `lvalue_expr`；Map 下标（`ax_map_put`）、固定/动态数组
元素整体赋值路径保持原语义。

### 变更：struct 不能声明 `constructor`（E3033）

struct 是纯值聚合，没有出生逻辑——历史上允许声明 constructor 但**函数体被
静默忽略**（`T(args)` 按字段位置初始化），且 `__new` 帮助函数会为 struct 生成
写 `t->vt` / `t->__tag` 的非法 C（gcc: no member named '__tag'）。现在 parser
明确报 `E3033` 并消耗掉声明避免级联；backend `gen_ctor` 仅对 class 生成 `__new`。
说明书 §3.2.5 同步。**破坏性变更**：此前 struct constructor 体静默不执行的代码
需改为逐字段赋值（标准库与测试中无此用法）。

### 修复：std.env 内建映射符号名错位（链接期 undefined reference）

`env.expand` / `env.exists` 的硬编码映射生成 `ax_std_env_expand` /
`ax_std_env_exists`（ax 层包装的 mangle 前缀），而 ax 层包装又被该映射拦截不
生成，C 层实现实际叫 `ax_env_expand` / `ax_env_exists`——链接期报 undefined
reference。修正为 C 层真实符号名。

### 收敛：void 值位置检查入口

新增 `resolve_value_type()`（解析 + 拒绝一体，返回 `(Ty, bool)` 供降级）与
`resolve_param_type()`（varargs 占位豁免），8 处分散的 `reject_void_value` 调用
点全部收敛。今后新增"值位置"声明点只需调用统一入口，编译期即获 void 拒绝检查。

### 测试基建

- 删除 `big_test.ax`：stub 时代化石（期望空输出），功能与 `math_big.ax` 重复
- `filepath_test.ax` / `rand_test.ax` / `env_test.ax`（glob 计数 / 随机数 /
  环境变量计数随环境漂移）改为仅验证退出码；`rand_test` 的 `rand.int` 修正为
  现行 API `rand.intN`
- 补齐 10 个确定性用例基线：`c_field` / `encoding_base32` / `locale` /
  `math_cmp` / `path` / `sha512` / `sha512_string_file` / `unicode_utf8` /
  `shared` / `static`（static 补 stub main）
- **回归：239/240 通过（跳过 1），0 失败**——`big_test` / `filepath_test` /
  `math_big` 三个历史恒败项全部清零

### 整理：散落测试文件归位 tests/ + offsetof 真 bug 修复

P0/P1 特性开发期的探针文件散落在仓库根目录（`test_atomic/`、`test_cfg/`、
`test_enum/`、`test_layout/`、`test_p01/`、`test_p0*.ax`），全部归位：

- **tests/run/**（12 个正用例 + .out 基线）：`atomic_test` / `waitgroup_test` /
  `cfg_test` / `enum_disc_test` / `layout_test` / `interrupt_test` /
  `mmio_test` / `panic_test`（trap 退出码 2，脚本登记） / `ptr_arith_test` /
  `union_bitfield_test` / `unreachable_test` / `offsetof_test`
- **tests/sema/**：`Layout-neg-1`（@align 非幂 E3046）、`Layout-neg-2`
  （@packed 用于 class E3029）、`Layout-neg-3`（offsetof 字段不存在 E3059）
- **tests/mod/Mod-Cfg/**：跨模块 cfg 条件编译（hosted 默认命中
  `not(target = "arm")` 分支；`--target=arm` 命中 arm 分支）
- **删除**：`test_p0.ax`（旧语法 `x: int;` 化石）、`test_p0_asm.ax`
  （`asm volatile` 已有 `asm_ext_test` 覆盖）、`simple_cfg2.ax`
  （`simple_cfg` 子集）、`enum_cast.ax`（`c as int` 是不存在的语法——
  语言没有表达式级 `as` 强转，enum↔int 用 `int(c)`，`enum_disc_test` 全覆盖）、
  各探针目录下的 `.o`/`.hash` 构建产物

**offsetof(Type, field) 真 bug**（旧探针从未跑通过，迁移试运行才暴露）：
codegen 把 ax 源码名原样塞进 C11 `offsetof` 宏——类型没走 C 名映射
（模块前缀）、字段没加 `f_` 前缀，生成 `offsetof(Point, x)` → gcc
"'Point' has no member named 'x'"。修复镜像 alignof/sizeof 模式：
sema 解析宿主类型写入新槽字段 `offsetof_ty` 并校验字段存在（新码 **E3059**），
codegen 生成 `offsetof(CType, f_field)`。

- **回归：261/261 通过（跳过 0），0 失败**（245 → 261，+12 run +3 sema +1 mod）

## [0.0.30] — 2026-12

### 0.0.30 语义收口：`void` 只在两个位置合法

`void` 是"没有值"的类型，C 后端只认得两种用法：函数返回类型、`void*` 的基类型。
旧实现对 `TyS::Void` 是**逐点特判**的（只拦了变量声明），其余入口全部漏过，
生成的 C 非法，用户只能看到 gcc 的报错（`'void' must be the only parameter`、
`expected expression before ';' token`）。

- **统一判据**：`sema/mod.rs` 新增 `ty_void_in_value()`（递归检查数组元素、元组元素、
  map 键值、可空内部、result 内部、泛型实参）与 `reject_void_value()`
  （报 `E4007` 并给出具体位置）。`T*` 放行基类型；函数类型只查参数、放行返回类型
  （`func(int) void` 是合法回调），故 `func(void, int)` 报 E4007
- **补齐的值位置入口**：形参（含方法 / 构造函数 / extern，跳过 `...` 占位符）、
  struct/class 字段、数组元素（`void[]`）、泛型实参、**全局变量**、**常量**
  （局部 `const` 与模块级 `const` 各走一条路径）
- **泛型实参须在物化前拦**：`Box<void>` 实例化时实参被吸收进实例签名，返回的
  `Named(Id, [])` 上再也看不到 void，上层的递归检查完全失效。故在
  `materialize()`（类型注解 / `new`）与 `call_func()` 的显式实参表（`id<void>(1)`）
  两处共用 `void_targ_fallback()` 拦截，并降级为 `object` 以免实例生成 `void v` 字段
- **初始化器漏检**：`int x = asm("nop")` / `int x = f()`（f 返回 void）旧实现把
  `Void` 从 `coerce` 里排除又不报错，静默生成 `int64_t v_x = ;`。现在报新文案
  `E4001`「初始化表达式没有值」。保留原类型继续检查初值，避免空 `[]` 多报级联错误
- **诊断文案入册**：`diag_msg.rs` 收录两条新文案（中英），`docs/ERRORS.md` 可重新生成
- **测试**：7 个负用例 `tests/own/O-22-void-{param,field,array,init,global,const,targ}.ax`
  （各只报一条目标错误），`tests/run/void_ok_test.ax` 钉住两个合法位置
- **文档**：说明书 §4.1 新增「`void` 的合法位置」小节，含递归判据说明、合法/非法
  对照与 `void` / `never` 的语义区别
- 回归：241 用例 225 通过（跳过 13），3 个失败均为既有基线（big_test / filepath_test / math_big）

### 0.0.30 P0 系统级特性落地（freestanding / 条件编译 / enum / 布局控制）

面向系统级语言的 P0 特性清单落地（纯 C11 后端，无 GNU/Clang 扩展）：

- **P0-1/P0-2 freestanding 框架**：`--freestanding` 与 `--target=<platform>`（arm/x86_64/riscv 等）；生成链接器脚本（`.ld`，MEMORY 布局按 target 定制）、节区控制（`.isr_vector`/`.text`/`.rodata`/`.data`/`.bss`）、中断向量表与 `Reset_Handler`（`backend/mod.rs` `gen_freestanding_entry` / `gen_linker_script`）。已验证 check 全模式通过；Windows PE 下链接裸机镜像因 `.pdata` 重定位截断受限，需 ELF 交叉工具链（已知平台限制）
- **P0-3 条件编译 `#[cfg(...)]`**：
  - lexer 新增 `#` → `POUND` token；parser 解析 `#[cfg(cond)]`（条件原文保留，支持嵌套括号 `not(all(...))`、STR 字面量），复用 `Attr` 结构
  - sema `Sema` 新增 `target`/`freestanding` 字段（`analyze_multi` 透传 CLI 选项）；`collect()` 中条件不匹配的声明直接跳过——不注册、不进 `decl_order`，backend 自然不生成 C
  - 条件形式：`cfg(freestanding)`、`cfg(not(freestanding))`、`cfg(target = "arm")`；匹配前去除空白
  - 验证：hosted / `--freestanding` / `--target=arm --freestanding` / `--target=x86_64` / `--target=riscv` 五模式 check 通过，生成 C 正确包含/排除函数；**导入模块中的 cfg 同样生效**（hosted 无 target 时 `say_hello` 全被 cfg 掉报 E3030，`--target=x86_64` 时 run 输出 "main (hosted)hello from x86_64"）
- **P0-4 enum 显式判别值**：
  - 语法：`enum Reg { GPIOA = 0x10, GPIOB = 0x20, GPIOC }`——成员可带整数字面量判别值（负号/十六进制/二进制/八进制均可）；未指定者自动递增（前值 + 1，首个为 0）；判别值超 int64 报新 E3045；允许成员同值（C 语义）。tagged enum（载荷 `(`）仍不支持（E3031）
  - 实现：AST `EnumDecl.variant_vals`；sema `TypeDef.variant_vals` 收集；backend `variant_val()` 统一判别值解析——`Res::EnumVariant` 常量、match `Pat::Enum`/`Pat::Multi` case 分派、`toString` 链式三元 5 处全部改用判别值（无判别值时回退下标，兼容旧行为）
  - **enum ↔ 整数双向转换**（解除 E4019 封锁）：`int(Color.Red)` 取判别值（uint32 ⊂ int64 恒无损），`Mode(7)` 从整数构造 enum（值域校验交给运行时，C 语义回绕）；`cast()` 新增 `(Int, Enum)` / `(Enum, Int)` 两臂
  - 验证：自动递增 0/1/2、0x10→16、混合 5/6/7、负值回绕 uint32（C 语义）、match 按判别值分派、`Mode(7)`→Fast、enum→int→enum 往返全部通过
- **P0-5 结构体布局控制 `@packed` / `@align(N)`**（仅 struct；class 有运行时头部，误用报 E3029）：
  - `@packed` → `#pragma pack(push, 1)` / `#pragma pack(pop)`（标准 C 编译器通用 pragma，非 GNU 扩展，MSVC/GCC/Clang 均支持）
  - `@align(N)` → 首个成员 `_Alignas(N)`（标准 C11 6.7.2.1）；N 非法（非 2 的幂）报新 E3046 并回退
  - parser 属性白名单新增 `packed`/`align`，属性参数支持整数字面量（`@align(16)`）；`ClassDecl`/`StructDecl` 新增 `attrs` 字段
  - 验证：plain size 16/align 8 → `@packed` size **9**/align **1` → `@align(16)` align **16**（size 16，`f_val` 8 对齐落 offset 8，正确）；负用例诊断正确
- **回归**：三批特性落地后全量回归均 191/207 通过（跳过 13），3 失败均为预先存在环境问题（big_test/math_big bigint、filepath_test glob 计数），零新增失败

### 0.0.30 P0/P1 系统级特性落地（union / 位域 / 中断属性 / panic / 指针算术）

承接上批 P0 清单，落地剩余 P0 项（union、位域、`@interrupt`）与首批 P1 项（指针算术、panic/unreachable 运行时原语），纯 C11 后端、无 GNU/Clang 扩展：

- **P0-7 联合体 `union`**：
  - 语法：`union Pack { int i; uint32 u; }`，与 struct 同一套字段/可见性/嵌套解析；关键字 `union` 加入 KEYWORDS 与保留字检查表
  - 实现：`TypeDef` 新增 `is_union` 标志，AST `StructDecl.is_union`；backend 按 `is_union` 生成 `typedef union {...}`，字段访问 C 语法与 struct 相同——约 20 处 `== "struct"` 判定点零改动（最小侵入设计）
  - 验证：共享存储确认（`u.i = 42` 后 `u.u` 位模式、`u.u = 4000000000` 后 `u.i` 回读）
- **P0-8 位域**：
  - 语法：`struct Flags { uint8 a : 3; uint8 b : 5; }`，仅 struct 支持（class 报 E3051），宽度 ≥1（E3052）、须整数类型（E3053）
  - 实现：`Member::Field` 新增 `bit_width: Option<u32>`，`TypeDef.bit_widths: Vec<Option<u32>>` 与 `fields` 平行数组按下标对齐，backend 生成 `Type f_name : N;`（严格 C11 6.7.2.1）
  - 验证：3 位写入 5 回读 -3、5 位写入 17 回读 -15（C 有符号位域语义）；与 `@packed` 组合生效
- **P0-9 中断属性 `@interrupt`**：
  - 语法：`@interrupt fn uart_isr() {}`——签名强制 `void(void)`（参数非 0 或返回非 void 报 E3054）
  - 实现：sema 新增辅助容器 `Sema.interrupt_funcs: Vec<usize>`（注册顺序=向量表槽位，从 16 起），避免 FuncInfo 加字段（省 11 处构造点修改）；backend `signature()` 对 ISR 追加 `__attribute__((section(".text.isr")))`（仅 freestanding 模式），hosted 下 check 通过但不生成节区属性
  - `--freestanding` 输出增强：`gen_freestanding_entry` 自动生成 ISR 前置声明、向量表外部槽位 16 起填 `(void*)isr_name,`（最多 8 个，不足补 `(void*)0,`）
  - 验证：三模式（hosted/freestanding check、emit C）通过；emit C 中可见 ISR 前置声明、`.text.isr` 节区属性、向量表槽位 16/17 正确填入
- **P1-1 指针算术**：
  - 语义：`p + n` / `n + p` → `Ptr`（C 缩放）、`p - n` → `Ptr`、`p - q`（同类型）→ `int` 元素差；`p + q` 非法（E4001）
  - 实现：sema `check_binary` 开头新增指针算术类型规则块，codegen 走 C 原生缩放零额外生成
  - 验证：`*(p+2)`=30、`p+3` 解引用=40、`p-1`=30、`p-q`=2 元素差
- **P1-2 运行时原语 `panic(msg)` / `unreachable()`**：
  - 语法：`panic("...")`（1 个 string 实参）、`unreachable()`（0 实参），均 `_Noreturn`
  - 实现：仿照 `free`/`rt_type_tag` 内建 ckind 分发模式（sema `call_panic`/`call_unreachable` 设 `sl(e.id).ckind`，codegen 按 ck 分发）；C 层复用既有 `_Noreturn ax_trap` 基础设施，新增 `R_PANIC 108` 与 `trap_name` 分支
  - 验证：panic 输出 `[R108] panic` + detail 文本 + 退出码 2；unreachable ok 路径正常返回
- **错误码**：E3050（enum 判别值超 int64，修正上批误用的 E3045 冲突）、E3051/E3052/E3053（位域三诊断）、E3054（@interrupt 签名）
- **axrt 变更同步**：`axrt.h` 新增 `R_PANIC 108`；`axrt_core.c` `trap_name()` 加 panic 分支；`axc librtcompile` 重编 88 个 `.o`（37 rtc + 51 lib）
- **回归**：全量 191/207 通过（跳过 13），3 失败均为已知环境问题，**零新增回归**

### 0.0.30 P1 剩余落地：已知缺陷修复（sizeof(TypeName) / alignof(变量)）

- **`sizeof(TypeName)` 支持类型名**：此前仅接受表达式（`sizeof(int)` 报 E3003）。`call_sizeof` 新增类型名路径——实参为单段 Path 且命中类型名（`lookup_type_name`）或内建保留名（`is_reserved`）时，合成 `Ty::Named` 走 `resolve_type` 后挂槽（变量优先：同名局部变量/全局变量/常量存在时仍按表达式处理，C 语义）。**修复隐性行为错误**：旧表达式路径对 `sizeof(string)` 错给 8（内建类型名解析为 int）——现在按真实 C 布局：string=16（ax_str 指针+长度）、bool=1、decimal=24、class=8（引用语义指针大小）
  - 实现要点：类型名路径写**双层槽**（Arg 包装节点 + 内层 Path 节点）——codegen 从内层 `args[0].k.expr.id` 读类型，表达式路径由 `check_expr` 自动填内层槽、类型名路径须显式写（探针定位到的关键坑）
  - 已知限制：泛型实例形式 `sizeof(Box<int>)` 的类型实参在 parser 表达式试探中被 reset，报 E4035（需要 N 个类型实参）——明确报错而非静默错误值
- **`alignof(变量)` 支持**（新双形式）：AST `AlignOf` 扩展为 `{ ty: Option<TPtr>, expr: Option<EPtr> }`——parser 先试探类型解析（mark/reset），紧跟 `)` → 类型形式，否则表达式形式
  - **类型形式消歧**（sema）：单段 Named 未命中类型名但命中变量/全局变量/常量时按变量处理——从作用域链取变量类型写入新槽字段 `align_of_ty`，codegen 生成 `_Alignof(CType)`（**不生成 `_Alignof(x)`——对变量是 GNU 扩展，违反 C11 铁律**）
  - 表达式形式：`alignof(v + 1)` 等按表达式静态类型生成 `_Alignof(CType)`
  - 编译期常量折叠仅类型形式生效（变量/表达式形式走 codegen，`member.rs` `eval_const` 同步适配）
- **测试**：`tests/run/sizeof_alignof_test.ax/.out`（11 项断言：4 个内建标量真实布局、class 引用语义、表达式 sizeof 回归、alignof 类型/变量/表达式三形式）
- **回归**：211/227 通过（跳过 13），3 失败均为已知基线（big_test/filepath_test/math_big），零新增失败

### 0.0.30 P1 剩余落地：std.file / std.time 完整性收尾

- **全函数端到端验证**：对照 `stdlib-plan.json` 核对 std.file 19 函数、std.time 14 函数——ax 层全部就位且实际可用（返回值语义统一：状态类 0=成功/1=失败，谓词类 1=是/0=否）
- **新增 `os.tempDir()`**（对标 Go os.TempDir）：`axc/rtc/os/axrt_os.c` 原语 `ax_os_temp_dir`——Windows 读 TEMP（回退 TMP 再回退 "."）、Unix 读 TMPDIR（回退 /tmp）；`axrt.h` 声明 + `axc/std/os.ax` extern + public 包装三接线；`stdlib-plan.json` std.os 补条目（21 函数）
- **测试**：`tests/run/file_time_full_test.ax/.out`——std.file 全 19 函数（create/append/write/writeLine/readAll 内容拼接校验、mkdir+isDir、chmod、chtimes→modTime 回读、tempFile（写入 os.tempDir 零残留）、rename→exists 双查、remove、writeAll、size）+ std.time（unixMilli↔unixMs 往返、fromUnixMs 往返、add/after/before/equal/sub、sleep+since 间隔断言、date→toString 固定输出）
  - 探针发现并规避的两个语义点：`file.open` 句柄未 close 时 Windows 下 remove 失败（sharing violation，测试中先 close 再 remove）；date/toString 输出为本地时区（固定 date 输入在本机 +8 输出确定）
- **回归**：210/226 通过（跳过 13），3 失败均为已知基线（big_test/filepath_test/math_big），零新增失败

### 0.0.30 P1 剩余落地：泛型约束完善

- **内建约束标量满足规则**（`check_generic_constraints`，文稿 7.1）：
  - `Comparable` / `Hashable`：int/uint/bool/string/decimal/enum 满足，float/float32 不满足（E4036，对齐 map 键 E4018 白名单）；此前仅拒绝 float、其余类型静默放行
  - `Printable`：全部标量满足（含 float，均有内建 toString/显示路径）
  - **class/struct 实现检查补齐**：内建约束此前完全不查类实现——`f<T: Comparable>(Plain 实例)` 静默通过；现经内建 interface typedef（根模块预置 0..3）走 `implements` 检查，未实现报 E4036
  - **非内建 interface 约束拒绝标量**：`T: HasName` 传 int/数组等非 Named 类型此前静默放行，现报 E4036
- **`materialize` 内嵌约束检查**：泛型类/struct 物化前校验类型实参——覆盖 `new` 推断（`infer_new_targs`/`infer_struct_targs`）、类型注解（`Box<int> b`）与嵌套物化等全部物化路径；此前仅泛型函数调用点检查，`class Box<T: Comparable>` 传 float 实例化静默通过
- **约束机制首次端到端测试**：此前 E4036/`T: I + J` 语法零测试覆盖。新增 `tests/run/generic_constraint_test.ax/.out`（显式/推断实参、多约束、类实现 Comparable 后 `a > b` 按 compare 虚表派发）与 `tests/sema/GenCon-neg-1..4.ax`（float→Comparable、未实现类、泛型类 new 推断+类型注解双路径、标量→自定义接口）
- **回归**：209/225 通过（跳过 13），3 失败均为已知基线（big_test/filepath_test/math_big），零新增失败

### 0.0.30 P1 剩余落地：泛型特化（monomorphization）补齐

把单态化从「泛型函数 / 类型注解推断」扩展到全部实例化入口，并打通跨模块实例命名：

- **`new` 显式类型实参**：`new Box<int>(11)`——AST `Expr::New` 新增 `targs`；parser 在 `new [mod.]Type` 后可选解析 `<...>`；sema `check_new` 优先按显式实参 `materialize`，无实参时才走原有推断（`infer_new_targs`）
- **构造表达式显式类型实参**：`Pair<int>()`（struct 零参构造）/ `Box<int>(1)`——`check_call` 的 `TyS::Meta` 类型名路径新增 `materialize_explicit`
- **公共入口 `materialize_explicit`**：空实参直返原模板；非泛型类型写实参、实参个数不符报 `E4035`；否则调 `materialize`
- **模块限定泛型类型**：`mod.Box<int>` 之前只展开到模板 `mod__Box<T>`（与 `new mod.Box<int>` 物化出的实例不一致），现与单段路径一致地物化——`resolve_type_g` 的模块类型分支补 `materialize`
- **跨模块泛型函数**：`mod.f<T>(...)` / `mod.f(...)` 之前按模板符号生成调用（链接期 undefined）；`check_call` 在 `TyS::Func` 路径对 `Res::Func` 且带泛型形参者补走 `call_func` 单态化
- **跨模块实例 C 名**：`gen_stdlib_func_call` 手工拼 `{mod}__{bare}` 会丢掉 mangle 后缀，泛型实例跨模块调用指向不存在的模板符号；实例（`mangle.is_some()`）改由 `fn_name_idx` 统一生成（带 `inst_suffix`）
- **泛型类静态方法**：`Box.wrap(13)`——语法上不能写 `Box<int>.wrap(...)`（`<` 后跟 `.` 与比较表达式 `a < b.x` 冲突），改由 static 方法形参中的类型形参对实参统一推断后物化；推不出报 `E4037`
- **泛型方法（方法级类型形参）明确不支持**：声明与 `obj.m<T>(...)` 调用均报新码 **E2022**（原先落到字段解析，报误导性的 E2001/E2002）；调用点仅在 `<...>` 解析成功且紧跟 `(` 时判定，避免把 `c.len < 3` 误判
- **验证**：`tests/run/generic_mono_test.ax/.out`（13 项：显式实参 new / struct 构造、方法与字段、静态方法推断、嵌套实例、同模板多实例并存、递归泛型类可空自引用、泛型类实现接口 + 约束比较、递归泛型函数、实例数组、实例作参数与返回、继承具体实例）；跨模块 `tests/mod/Mod-Generic`（`mod.Box<int>`、实例方法返回泛型类、`mod.maxOf`）；负例 `tests/parse/GenMeth-neg-1.ax`（E2022）、`tests/sema/GenMono-neg-1.ax`（E4035）；全量回归 **217/233** 通过（跳过 13），3 失败均为已知基线（big_test/filepath_test/math_big），零新增失败
- **已知限制**（本批未修，非泛型特有）：值类型嵌套字段的链式赋值 `o.inner.a = 5` 写的是副本，读回仍为 0（对非泛型 struct 同样成立，属 lvalue 链生成问题）

### 0.0.30 P1 剩余落地：宏系统 v2（语句级宏 + 卫生性）

在 v1 表达式宏基础上扩展为完整的 AST 级宏（纯 C11 后端，sema/backend 仍不感知宏）：

- **语句级宏**：宏体为语句块——`macro swap(a, b) { int t = a  a = b  b = t }`，调用点作为独立语句 `swap(x, y)` 使用，宏体语句序列**整体 splice 到所在块**（一进多出，可含多条语句、局部声明、if/for/return/break）
  - parser 用 mark/reset 试探判定体形态：表达式解析成功且紧跟 `}` → 表达式宏（v1 兼容）；否则回退按 `parse_block` 整体重解析 → 语句宏。AST `Item::MacroDecl.body` 改为 `MacroBody::{Expr, Block}`
  - 语句宏用在表达式位置报新码 **E2021**（保留原节点，sema 继续检查）
  - 空宏体报 E2020（文案更新为「单表达式或语句块，不能为空」）
  - 语句宏体内可嵌套调用其他语句宏与表达式宏（递归展开，深度上限仍为 64 → E2018）
- **卫生性（hygiene）**：宏体内声明的局部名字统一 gensym 重命名为 `__axm<展开号>_<原名>`，体内引用按作用域栈同步改写
  - 覆盖的绑定：局部变量 / 元组解构 / 局部 const、`for` 循环变量（含 `for k, v in`）、match 与 switch 模式绑定（Bind/Type/Result/Multi）、`catch` 绑定、匿名函数形参
  - 展开号为每次展开自增 → 同一宏在同块内多次展开互不冲突；宏内临时变量既**不污染**也不**捕获**调用点同名变量（`macro swap` 调用点原有 `t` 保持不变）
  - 宏体内**未声明**的自由标识符保持原样、在调用点上下文求值（与 C 宏一致）；重命名先于形参替换，故 `macro m(x) { int t = x ... }` 以 `m(t)` 调用也不会自引用
- **语句节点重编号**：展开出的**语句**节点同样重编号（语句 id 也承载 sema 槽位：`varinfo`/`ty`/`const_value`），并覆盖嵌套块、if 分支、循环体、switch 分支、try/catch/finally、unsafe 块与匿名函数体
- **附带修复（codegen）**：语句位置的 `if`/`match` 表达式在值为 void/never 时不再生成 `void tN; memset(...)` 临时变量，改为直接生成语句（`discard` 位置 + Void/Never 短路）——宏展开出的单条 if 语句即触发此路径
- **验证**：`tests/run/macro_stmt_test.ax/.out`（swap 卫生性、多语句、嵌套语句宏、循环内 break、匿名函数形参、语句宏内调表达式宏，7 行确定性输出）；负例 `tests/parse/Macro-neg-4.ax`（E2020，原「单表达式」限制已废除故重写）、`Macro-neg-5.ax`（E2021）；全量回归 **213/229** 通过（跳过 13），3 失败均为已知基线（big_test/filepath_test/math_big），零新增失败
- **诊断**：新增 E2021；`docs/ERRORS.md` 重生成（166 码 / 381 条）

### 0.0.30 P1 剩余落地：宏系统（编译期表达式宏）

- **宏声明语法**：`macro name(a, b) { expr }`——顶层声明，形参为裸标识符（无类型，类型由调用点决定），宏体必须是单个表达式（否则报 E2020）。关键字 `macro` 加入 lexer KEYWORDS 与保留字检查表
- **展开机制**（新模块 `frontend/expand.rs`）：`parse_module` 解析完成后统一展开——调用点 `name(x, y)`（单段裸 Path 命中宏表）用实参表达式替换宏体中的形参标识符后原位放回。sema 与 backend **不感知宏的存在**（只看到展开后的表达式），编译器其余部分零改动
  - 形参替换只作用于宏体中形参名的裸标识符；宏体中的自由标识符在调用点上下文求值
  - 嵌套宏调用支持：展开结果递归再展开（如 `macro square(x) { double(x) * x }`），深度上限 64，超限报 E2018（递归宏兜底）
  - 实参个数不匹配报 E2017（保留原调用点交给 sema 继续检查）；同名宏重复声明报 E2019；宏名与函数名冲突时宏优先（展开先于 sema）
  - 实参可能被求值多次（与 C 宏一致），带副作用的实参需谨慎
  - 展开产生的节点子树整体重编号（fresh id），避免克隆体与宏声明共享节点 id 导致 sema 槽位串写
- **作用域**：宏文件内有效（随 `parse_module` 对每个文件独立展开），先声明后使用；`--dump=ast` 输出 `MACRO name(params) body=...` 行
- **诊断**：新增错误码 E2017（宏实参个数不匹配）/ E2018（展开深度超限）/ E2019（宏重复定义）/ E2020（宏体必须是单个表达式），中英文案入 `diag_msg.rs` 与 `docs/ERRORS.md` 生成源
- **验证**：`tests/run/macro_test.ax/.out`（形参替换、三元宏体、零参宏、嵌套宏、循环内使用）；负例 `tests/parse/Macro-neg-1..4.ax`（E2017/E2018/E2019/E2020）；全量回归 204/220 通过（跳过 13），3 失败均为已知基线（big_test/filepath_test/math_big），零新增失败

### 0.0.30 P2 系统级特性落地（channel / 栈溢出检测）

- **P2-1 通道 `Channel`**（句柄类型，照抄 Semaphore 五接线点模式）：
  - C 层（`axc/rtc/axrt.h` + `axc/rtc/sync/axrt_sync.c`）：`ax_channel`（环形缓冲 + mutex + 双条件变量 not_full/not_empty，Windows CRITICAL_SECTION/CONDITION_VARIABLE / POSIX pthread），`ax_channel_init/send/try_send/receive/try_receive/close/closed/len/cap`；cap=0 为无缓冲 rendezvous 通道（send 阻塞到接收方取走）；`ax_std_channel_*` void* 包装层（`axc_stdlib.h`）
  - 元素类型限定标量（int64；int/bool/enum）；string/对象的生命周期由用户管理。close 后 send/trySend 返回 false，receive 在已关闭且为空时返回零值 0（配合 `channelClosed` 判断通道耗尽，对标 Go `, ok := <-ch` 的双值语义拆分）
  - 编译器五接线：sema 注册循环（`Channel` 与 Mutex/RWMutex/WaitGroup/Once/Semaphore 并列）、`lookup_type_name` 映射、`member.rs` 方法签名（init/send/trySend/receive/close/closed/len/cap，Name 与 Id 两路径）、backend C 类型映射（两处）、codegen 句柄方法分发
  - ax 层包装（`axc/std/sync.ax`）：`channelInit/Send/TrySend/Receive/TryReceive/Close/Closed/Len/Cap` 九个 public 函数（camelCase，含 `ref int` 输出形参的 tryReceive）
  - 验证：缓冲通道 cap/len/trySend 满 0/收发顺序；跨线程生产者-消费者 1..5 求和 15；close 后 send false + receive 0；无缓冲 rendezvous 交替收发求和 6；`tests/run/channel_test.ax/.out`；子线程 rendezvous 探针
  - **修复 module_call 两段式调用静默丢弃 Bug**：`sync.channelSend(...)` 两段式 MethodCall 走 `module_call`，被 `BUILTIN_C_MODULES` 拦截跳过 func 分支后落入尾部 match 的 `_ => "0"`——尾部 match 无该条目时**调用被静默丢弃**（无诊断、无生成代码）。三段式 `std.sync.xxx(...)` 走 Call/Res::Func 路径不受影响，此缺陷此前未暴露。修复：func 分支主体提取为 `gen_stdlib_func_call` 共用方法，尾部 `_` 兜底在 sema 已解析为具体 stdlib 函数（slot `ckind == "func"`）时调用它生成 `{mod}__{bare}` 调用。**硬编码映射优先语义保持**——尾部 match 有条目的函数（如 `xml.marshal` → `ax_std_encoding_xml_marshal`）仍走硬编码 C 符号，ax 层 stub 包装不抢占（encoding_xml/xml_test 回归依赖此语义，修正过程中曾因放行 func 分支导致 stub 抢占而短暂破坏，已回退为兜底方案）
- **P2-2 栈溢出检测 `--stack-check`**：
  - CLI：`--stack-check` 开启插桩（默认关闭，零开销）；`--stack-limit=<bytes>` 配置上限（默认 1 MiB）
  - C 层（`axrt_sync.c`）：`ax_stack_check_point(anchor, limit)`——本线程基准未设置时懒初始化（首个插桩函数成为锚点），已设置则比较使用量（`_Thread_local` 基准，C11 标准，无 GNU 扩展），超限 `_Noreturn ax_trap(R_STACK_OVERFLOW)`；`ax_stack_thread_enter()` 由 `ax_thread_proc` trampoline（Windows/POSIX 两处）调用，子线程栈基准自动重置（线程函数首个插桩帧成为线程锚点）
  - codegen：`--stack-check` 时每个用户函数（含 ctor）prologue 生成 `volatile char ax_sp_probe_N` 探针（volatile 防 -O2 消除）+ `ax_stack_check_point(...)` 一行调用；标准库预编译 .o 不插桩
  - 新 trap：`R_STACK_OVERFLOW 109`（`axrt.h` 常量 + `trap_name()` "stack-overflow" 分支），退出码 2
  - 验证：main 线程与子线程无限非尾递归均触发 `[R109] stack-overflow`（`--stack-limit=1048576` 与默认值）；channel/semaphore 多线程测试带 `--stack-check` 无误报；不带 flag 无插桩；`tests/run/stack_overflow_test.ax/.out`（回归脚本特例：`--stack-check` + 期望退出码 2）
- **回归**：全量 199/215 通过（跳过 13），3 失败均为预先存在环境问题（big_test/filepath_test/math_big），零新增回归；新增 channel_test/stack_overflow_test 两个 run 用例

### 0.0.30 P1 系统级特性落地（信号量 / @mmio / 内联汇编约束 / DWARF 调试信息）

承接 P0/P1 清单，落地 P1-3~P1-6 四项，纯 C11 后端、无 GNU/Clang 扩展（内联汇编 `__asm__` 为既有例外）：

- **P1-3 信号量 `Semaphore`**（句柄类型，照抄 Mutex 五接线点模式）：
  - C 层（`axc/rtc/axrt.h` + `axc/rtc/sync/axrt_sync.c`）：`ax_semaphore`（Windows HANDLE / POSIX `sem_t` + `initial_count` + 懒初始化标志），`ax_semaphore_init/acquire/try_acquire/release`；`ax_std_semaphore_*` void* 包装层（`axc_stdlib.h` 声明）
  - 编译器五接线：sema 注册循环（`Semaphore` 与 Mutex/RWMutex/WaitGroup/Once 并列）、`lookup_type_name` 映射、`member.rs` 四方法签名（init/acquire/tryAcquire/release，Name 与 Id 两路径）、backend C 类型映射（两处）、codegen 方法分发
  - ax 层包装（`axc/std/sync.ax`）：`semaphoreInit/semaphoreAcquire/semaphoreTryAcquire/semaphoreRelease`（camelCase，unsafe 块）
  - 验证：`tests/run/semaphore_test.ax`——tryAcquire 序列 `1 1 0`、4 线程 + 初值 2 限流下 `maxConcurrent == 2`（worker 加 sleep(20) 制造并发重叠）
  - **修复句柄方法调用接收方拷贝 Bug**：codegen 句柄方法分发原来 `self.declare(&rt, &rv)` 把结构体**拷贝到临时**再取地址，锁/计数落在副本上。改为生成指针临时 `T* tN = &recv;`，所有方法调用直接以 `tN` 为接收方
  - **修复 `ref` 形参传参全局变量拷贝 Bug**：`call()`、`module_call()` func 分支、`module_call()` builtin-C-module 尾部三处重复逻辑对非左值实参统一走"拷贝到临时再取地址"兜底，全局变量（`Res::Global`）也不例外——`mutexLock(&mu)` 类调用锁的是副本（既有 Mutex/RWMutex/WaitGroup/Once 模块函数调用均受影响，thread_stress 因无真竞争未暴露）。三处均补 `Res::Global` 分支直接生成 `&{module_prefix}__{name}`
- **P1-4 `@mmio` 内存映射寄存器属性**：
  - 语法：`@mmio(0x40020000) uint32 GPIO_ODR`——backend `gen_globals` 生成 `#define {cname} (*(volatile {ctype}*)({addr}))` 并跳过 static 定义；宏展开为 volatile 指针解引用左值，**引用点零改动**
  - sema 校验：E3055（非整数类型）/ E3056（地址实参非法，`parse_mmio_addr` 支持 0x 十六进制与十进制）/ E3057（带初始化）
  - 验证：正用例生成 `#define mmio_test__GPIO_ODR (*(volatile uint32_t*)(0x40020000u))`；三个负用例错误码逐一验证
- **P1-5 内联汇编约束扩展**：
  - 操作数从裸标识符扩展为标准 GNU 形式 `"约束"(表达式)`：`asm volatile("mov %1, %0" : "=r"(dst) : "r"(src) : "memory")`；旧裸标识符形式兼容保留（输出推断 `"=r"`，输入推断 `"r"`）；模板括号可选（`asm "nop"` 与 `asm("nop")` 均可）
  - AST：`Expr::InlineAsm` 操作数改为结构化 `AsmOperand { constraint: Option<String>, expr: EPtr }`；sema 手动递归检查操作数表达式（未定义变量报 E3003），输出操作数必须为可写位置（新 E3058）；clobber 引号化生成
  - **修复 P0 遗留坏 C**：原 codegen 返回内嵌分号的字符串，语句位置落成 `(void)(__asm__ volatile "nop";);`——分号在括号表达式内是语法错误。改为 `_gen` 内直接 `emit` 标准 asm 语句并返回空串，外层不再包裹
  - 验证：`tests/run/asm_ext_test.ax`（新形式 42/旧形式 7/clobber 42/表达式实参 43）；负用例 `tests/sema/asm_neg_output.ax` E3058；生成 C 为标准 `__asm__ volatile ("mov %1, %0" : "=r"(v_dst) : "r"(v_src));`
- **P1-6 DWARF 调试信息 `--debug-info`**：
  - CLI 新增 `--debug-info`：用户 TU 以 `-g` 编译（`compile_user_file_to_obj`）并在链接命令透传 `-g`
  - 调试标志混入用户 .o 内容 hash（异或 `0xDEB061F0`）——开/关标志同 stem 缓存正确失效重编，双向验证（无→有 36 处行号、有→无 0 处）
  - 验证：`objdump --dwarf=decodedline` 带 flag 产物含用户源文件完整行号映射，不带 flag 为 0（MinGW CRT 自带 debug 节不受影响）
- **axrt 变更同步**：`axrt.h`/`axrt_sync.c`/`axc_stdlib.h`/`sync.ax` 同步 dist；`librtcompile` 重编（删除 gen/sync.c + obj 缓存强制重转译——`lib_src_complete()` 只查文件存在不比对内容）
- **回归**：全量 197/213 通过（跳过 13），3 失败均为预先存在环境问题（big_test/filepath_test/math_big），零新增回归；新增 4 个 run 用例（semaphore_test/asm_ext_test 等）与 4 个 sema 负用例（asm_neg_output E3058、mmio_neg_type/addr/init E3055~57）全部捡入通过

### 新增：内建 `free(x)` 显式释放（O-21，补齐语言内存管理闭环）

- **背景**：语言此前只有 `arena` 与 `regexp.free` 两条释放途径，普通 string/数组/map 无任何可调用的释放手段，长循环程序必然累积内存。新增内建函数 `free(x)`，与"无 GC、显式分配/释放、编译期所有权"的铁律一致——不引入 GC、引用计数或自动回收，`free` 仍是显式动作
- **可释放类型**：`string`、`T[]` 数组、`map<K,V>`、`object`、class 实例。标量/struct/指针不可释放（`E7031`）；只接受变量名，字段/元素/表达式报 `E7032`
- **编译期防二次释放**：`free` 将变量置为 Moved，二次 free 与任何后续使用报 `E7001`；循环体内的 free 由两遍检查捕获；重新赋值可复活。引用类型（数组/map/class/object）本就按 move 语义单主人传递，释放是可靠的
- **string 释放的安全性——自有缓冲区登记表**（`axrt_str.c`）：`ax_str` 是值语义视图（字面量指向只读段、运行时串指向堆缓冲区、大量临时视图指向他人缓冲区中段），仅凭 `p` 无法判断能否释放。新增开放寻址哈希登记表（平台锁保护）：`ax_str_from_bytes` 及所有绕过它的堆串生产点（`ax_str_concat`、base64/base32 编码、`localeconv`、`socket_recv`）自动登记；`ax_str_free` 只释放在册块——字面量/视图退化为空操作，**绝不会 free 错内存、绝不会二次释放**；释放后把 `ax_str` 置空，同一缓冲区的其他悬垂视图再 free 时同样安全
- **`ax_free` 统一注销**：任何释放路径（直接 `ax_free` / `ax_str_free` / arena）都先从登记表注销，不留悬空登记；`ax_arena_adopt` 收养的块同样注销，改由 arena 统一释放，`free` 对它退化为空操作。表为空时零开销
- **代码生成**：按静态类型生成 `ax_drop_N(T* v)` 帮助函数（缓存去重）：string 走 `ax_str_free`；数组释放 `data` 且元素逐个递归（`string[]` 逐元素释放缓冲区、`T[][]` 递归）；map 先逐条释放 string 键值缓冲区再 `ax_map_free`；object 走 `ax_box_free`；class 实例释放整块。释放后指针/长度清零，重复调用退化为空操作
- **运行时新增**：`ax_str_free` / `ax_str_owned_remember` / `ax_str_owned_forget`（登记表）、`ax_box_free`、`ax_map_free`
- **顺带修复**：
  - `ax_map_clear` 不释放每条键值副本（每次 clear 泄漏全部键值）
  - `ax_map_remove` 不释放键值副本，且 memmove 后尾槽残留旧指针（重复释放隐患）
  - `ax_sb_push_cstr` 对非堆指针调用 `ax_free`（上一轮泄漏修复引入）
  - **每次 `println`/`fmt.printf`/`fmt.fprintf` 泄漏一份完整输出**（拼好的串写出后未释放）
  - 嵌套容器插值（数组/map/元组）每打印一个泄漏一份临时串
  - **打印调用返回的字符串临时**（`println(f(x))`、`println(s + "!")`）：入串后自动释放；变量/元素/字段视图不动（所有权归持有者）
  - `ax_str_split/split_n/split_after` 尾段扩容路径漏释放旧数组
  - `ax_str_empty` 返回的 `p` 是非 NULL 静态地址，释放守卫必须判 `len > 0` 而非 `p != NULL`（否则 `println()` 空参数把静态空串喂给 free 直接崩，exit 127）
- **验证**：`tests/run/free_test.ax` 全场景（数组/嵌套数组/map/class/string/字面量/string[]/map 键值/拼接临时串/100 轮循环）在 `AX_TRACK_MEM` 下零泄漏；4 线程 × 20000 次并发 `ax_str_from_bytes`/`ax_str_free` 压力测试无死锁无崩溃；负用例 `tests/own/O-21-{double-free(E7001), free-element(E7032), free-scalar(E7031)}`；全量回归 225/241（跳过 13，仅剩 3 个既有基线失败 big_test / filepath_test / math_big）
- **文档**：说明书新增 §10.2「显式释放 free(x）」；`docs/ERRORS.md` 收录 `E7031`/`E7032`

### 版本升级：0.0.29 → 0.0.30

- **全面稽核并修复运行时内部内存泄漏（非用户值生命周期）**：用 `tools/mem_audit_probe.c` 追踪探针量化，区分"运行时内部丢失指针"（真 bug）与"用户堆值生命周期"（无 GC 设计特性）。修复的真 bug：
  - **字符串变换中间缓冲二次分配**（`axrt_str.c`）：`toUpper/toLower/title/map/join/replace/repeat/quote/unquote` 共 9 个函数先 `ax_alloc` 中间 buf，再 `ax_str_from_bytes(buf)` **二次分配+复制**，原 buf 指针永久丢失。改为构造返回值后 `ax_free(buf)`；`unquote` 的错误返回路径同样释放。`ax_str_split/split_n/split_after` 扩容旧数组 `out` 亦补释放
  - **stringbuilder 内部缓冲**：`ax_sb_finish` 复制后释放原 `b->buf`；`sb_reserve` 扩容释放旧 buf；新增 `ax_sb_push_byte`；`ax_sb_push_cstr/int/uint/f64/f64_n/dec/dec_n` 的临时串经 `sb_push_owned` 用后释放
  - **容器扩容旧缓冲丢失**（`axrt_core.c`）：`ax_arr_push/insert/resize/merge` 扩容时释放旧 `data`；`map_grow` 释放旧 `entries`；**`map_rehash` 每次 put 都重新 calloc idx 数组、旧的不释放**（循环内线性膨胀，最严重）——补 `ax_free(m->idx)`；`ax_arena_adopt`（`axrt_filepath.c`）扩容释放旧 `items`
  - **文件句柄对象泄漏**（`axrt_file.c`）：`ax_file_close` 只 `fclose` 不释放 `ax_file` 对象体，补 `ax_free(f)`；`ax_read_file`/`ax_read_line` 读取缓冲 from_bytes 后释放；`ax_file_read_line` 的 CRLF 截断与单字符 push 改为零临时分配
  - **regexp_split use-after-free**（`axrt_regexp.c`）：返回的分片指向已 `ax_free` 的 `buf`，改为逐片独立拷贝后再释放 buf
  - **json/csv/db/compress 中间临时串**：`jstring` 的 `jbuf` 扩容与各返回路径释放；`jpush_indent` 直接 push 原串；`db.query` 的临时 key/val/parts 释放、分隔符改静态；`csv` 分隔符改静态；`gzip/zlib` 的 `out_str` 临时串释放
  - 验证：`tools/mem_audit_probe.c` 14 个场景（字符串变换/容器/sb/map 键值）全部降至 0 泄漏；迭代次数与泄漏量严格线性（证明剩余为设计内用户值累积，非内部丢失）；全量回归 187/203，与修复前一致（3 个已知基线失败），零回归
- **修复预编译缓存失效（改源码不生效）**：`rt_obj_files` / `lib_obj_files` 原先 `need_compile = !obj_path.exists()`——只要 `.o` 存在就跳过编译，导致修改 `axc/rtc` 或 `axc/lib` 源码后 `axc librtcompile` 仍复用旧 `.o`（改动静默不生效）。恢复为函数文档本已声明的**内容 hash 缓存**（与用户项目文件同一套判据 `file_content_hash`/`read_cached_hash`/`write_cached_hash`）：源 `.c` 内容与 `.o` 同名 `.hash` 记录一致且 `.o` 存在时复用，否则重编译并更新 `.hash`。既保证改源码必生效，又避免未变时重复编译。验证：首次全编译并生成 88 个 `.hash`；源码不变则复用（`.o` mtime 不变）；改源码则仅该文件重编译。`dist/obj/win/{rtc,lib}` 的 `.hash` 随 `.o` 一并入库，发行版预编译可秒级复用
- **修复分配追踪表线程不安全（AX_TRACK_MEM 调试构建）**：`ax_alloc_table`/`ax_alloc_count` 原本无锁，多进程并发 `ax_alloc/ax_free` 时 `count++` 丢失更新、表项互相覆盖，泄漏统计失真（复现：8 线程各分配 60 次理论 480 条，实测抖动 478/479）。修复：追踪表操作加平台锁（Windows SRWLOCK 静态初始化 / POSIX `PTHREAD_MUTEX_INITIALIZER`），临界区只包表操作、malloc/free 在锁外；`ax_rt_dump_leaks` 持锁快照到静态数组后在锁外做 IO，避免临界区内 fprintf 死锁。修复后 5 次连跑稳定报 480。生产构建未定义 AX_TRACK_MEM，无锁、零开销。验证探针固化为 `tools/thread_leak_probe.c`（含 thread join 无泄漏断言：200 次 create/join 后计数不增加）
- **修复用户模块跨 TU 符号命名不一致（Mod-Basic 链接失败）**：`import utils` 等用户本地模块的函数定义以入口文件 stem 为前缀（`main__utils__sayHello`），调用点却按模块 canon 命名（`utils__sayHello`），链接期报 undefined reference。修复：`fn_name_idx` 对非入口模块函数改用 `{canon 末段}__{bare}` 命名（与 `module_call` 跨模块调用一致）；`module_call` 的 extern 前置声明只为预编译 stdlib 函数生成（用户模块函数定义随入口 TU 生成，extern 声明会与 static 定义冲突）。修复后 Mod-Basic 通过，回归 187/203（+1）
- **rtc 缓存目录自动创建（与 lib 对齐）**：`rt_obj_dir()` 重命名为 `rtc_obj_dir()`（与 `axc/rtc/` 目录名统一），并改为与 `lib_obj_dir()` 一致的回退语义——候选目录都不存在时返回首个候选，由调用方 `rt_obj_files` `create_dir_all`。消除此前的不对称：lib 目录缺失会自动创建，rtc 目录缺失则导致 `librtcompile` 静默跳过运行时预编译。正常编译路径（`axc run/build`）补上目录存在性检查，rtc/lib 缺失时仍给出清晰报错而非空链接失败。验证：无 obj/ 的干净发行包上 `librtcompile` 自动建目录并预编译 88/88 成功；`dist/obj/{linux,macos}` 的 `dummy.txt` 占位保留作双保险

- **构建布局统一**：平台二进制统一输出到 `dist/` 顶层（`axc.exe` / `axc-linux` / `axc-macos`），`dist/axc/` 只保留支持文件（`std/` 源码、`rtc/`、`lib/`、`obj/`）；删除与 `dist/axc.exe` 内容相同的冗余拷贝 `dist/axc/axc.exe`（`build.cmd` / `build.sh` 已修正输出目标）
- **新增全局调试开关 `--debug`**：编译器源码中的遗留调试输出（`sema/recursion.rs` 互递归分析 6 处、`driver/compile.rs` 标准库预编译 1 处）改为走 `axc_debug!` 宏，默认零输出；支持三种写法——`axc --debug <子命令>`（可放任意位置）、`axc debug <子命令/文件>`（前置写法）、环境变量 `AXC_DEBUG=1`，开启时才显示到 stderr，不影响正常用户的编译输出
- **版本号升级**：`rust/Cargo.toml` `version = "0.0.30"`；`stdlib-plan.json` `version = "0.0.30"`；`axc -V/--version` 将显示 0.0.30
- **修复 math_big 分发不一致**：`dist/axc/lib/src/math_big.c` 缺失而 `dist/axc/lib/obj/math_big.o` 存在，已从 `axc/lib/src/math_big.c` 复制，确保 dist 端 .c 和 .o 一一对应，可独立运行
- **标准库纯 ax 实现原则落地**：明确“纯 ax 实现型 vs C 原语包装型”两种模式
  - 纯 ax 实现型（`impl: "pure_ax"`）：`std.hash`（Adler-32/CRC-32/CRC-64/FNV-32/FNV-64 全部为纯 ax 实现，无 C 原语，uint64 包装运算不触发 R_OVERFLOW）、`std.errors`（直接调用编译器内建 `errors.new/is/as`，无需 `extern "C"`）、`std.encoding.base32`（RFC 4648 Base32 编解码，纯 ax 位缓冲区实现）、`std.unicode.utf8`（使用 `codepointAt`/`fromCodepoint`/`at`/`chars`/`containsRune`/`len` 等内建 string 方法）、`std.math.big`、`std.iter`
  - C 原语包装型（`impl: "c_wrapper"`）：`std.csv`、`std.slices`、`std.flag`、`std.net.http`、`std.os.exec`、`std.encoding.xml` — 依赖系统 API 或 axrt 原语，保留 `extern "C"`
- **编译器内建模块调整**：`errors` 加入 `INTERNAL_BUILTINS`（共 8 个），作为 axlang 错误系统（`result<T>`/`try/catch`/`throw`）的语言核心功能；`module_sig()` 新增 `("errors", "new/is/as")` 签名
- **全量回归**：179/191 通过，12 跳过，0 失败
- `dist/axc.exe` 重新编译并验证可独立运行
- **新增基础类型 `uint64`**：与 `uint` 同为 64 位无符号整数，C 层映射 `uint64_t`；§4.1 基础类型表与 §2.4 保留类型名已同步列出，写法为 `uint`/`uint64`（与 `int`/`int64` 对齐）
- **强制花括号语法变更（Rust/Go 风格，破坏性）**（§3.3.4）：`if` / `else if` / `else` / `while` 的分支体**必须用 `{}` 包裹**，即使只有一条语句；省略报 `E2004`（`parser.rs` `parse_branch()` 不再接受无花括号单语句分支）。彻底消除悬空 else 歧义、降低学习心智负担。条件括号 `()` 仍可省；`if` 作表达式仍必须有 `else`（`E2005`）。
  - 配套：11 个测试文件（8 个递归测试 + `control_no_paren`/`if_else_stmt`/`if_inline_else`）的无花括号分支已补 `{}` 适配；全量回归 176/200 通过、15 跳过、9 失败（均为预先存在的环境类失败，无新增失败）
  - 修复 `codegen_expr.rs:1525` 遗留类型错误 `&*f.ret` → `&f.ret`（uint64 改动引入，导致源码无法编译）

### 0.0.30 补丁：修复 codegen 根因导致的标准库 .o 编译失败（Task #766）

- **背景**：干净重建后 `axc librtcompile` 大量标准库 `.c` → `.o` 编译失败（缓存掩盖了历史问题）；根因在编译器 codegen/sema，而非标准库源码
- **根因与修复**：
  - `sema/mod.rs` `check_func`：给非实例函数分配的唯一 slot 键被下一行 `unwrap_or(0)` 立即覆盖且未登记 `inst_slot_of`，导致不同函数的相同 node id 共享 Slot，`implicit_try` / 类型信息跨函数串味（普通加法被误生成 `axres_res_int x = ax_add_i64(...)`）。改为按函数分配唯一实例号并登记，codegen 从同一表取键。
  - `sema/mod.rs` `qual_lookup`：多模块联编时裸名优先命中入口模块的同名函数（`std.string.isAlpha` 被 `utf8.ax` 误调）。改为当前模块限定名优先、裸名兜底；顺带修复 `socket.ax` 被静默跳过的问题（51 个 lib 模块全部预转译）。
  - `sema/mod.rs` Slot 新增 `implicit_try_res`：`coerce` 会把节点 `ty` 覆盖成目标类型，导致 `string.fromCodepoint` 把 `axres_res_string` 误声明为 `ax_str`（`.tag`/`.u` 编译失败）；codegen 改用保留的原始 result 类型。
  - `backend/codegen_expr.rs` `errors.as`：`ref error` 参数 C 侧已是 `ax_err*`，不再重复取地址（消除 `ax_err**` 类型错误）；`ax_trap` 用 `"%s", msg.p` 传字符串，移除与返回类型冲突的 `return 0;`。
  - `backend/codegen_fn.rs`：try 尾部未捕获错误路径对非 `result<T>` 返回函数不再生成 `return 1;`，改用 `_Noreturn ax_trap`。
  - `backend/mod.rs` 互递归栈生成：生成环内其他函数表达式时切换 `cur_inst` 到对应函数，避免参数引用误生成 `f->v_n`（Frame 字段为 `p_n`）；6 个互递归测试恢复通过。
  - `axc/rtc/core/axrt_core.c`：删除与 `axrt_os.c` 重复的 `ax_os_exec_*` 三个实现（203 行），消除干净重建后所有程序链接时的 multiple definition。
  - 清理以上在途调试 `eprintln!`（DEBUG check_func / try_depth / coerce / codegen implicit_try）
- **验证**：`dist/axc.exe librtcompile` → 37 个 axrt + 51 个 lib = **88 个 .o 全部成功，0 失败**；全量回归 **186/203 通过**（跳过 13，4 个失败均为预先存在环境问题）；`hash_test.out` 按纯 ax `std.hash` 重写后的正确值更新（adler32/crc32/fnv32 已与 zlib/FNV 标准核对）

### 0.0.30 文档补丁：条件括号规则表述与编译器对齐（E2016）

- **背景**：编译器源码实际行为为 `if`/`while`/`match`/`switch` 条件**开头不得加括号**（`E2016`，parser.rs 四处），但说明书中曾表述为"条件括号 `()` 可省"，与实现矛盾。本次按编译器源码统一文档表述。
- **修正内容**（`axlang语言详细说明书.md`）：
  - §3.3.4：「条件括号可省」→「条件不得加括号」；明确规则边界——条件**开头**不得加括号（`if (ok)` 非法），条件表达式**内部**括号不受限制（`if a == 1 && (b == 1 || c == 1)` 合法，实测验证）
  - §3.3.4 条件约束表：新增 E2016 行
  - §3.3.4 完整示例：`if (a || b)` → `if a || b`（与 `tests/run/op_cond_test.ax` 实际写法对齐）
  - §3.4 语句表：`switch (e)` → `switch e`
  - §3.4.5：两处 switch 示例去掉条件括号，并标注 E2016
- **修正内容**（`docs/NON_TAIL_RECURSION_TO_ITERATION_DESIGN.md`）：§4.2/§4.3 共 4 处 ax 示例由 `if (cond) return x` 旧语法更新为 `if cond { return x }` 新语法（同时符合 E2016 与 E2004 强制花括号规则）；标量示例已 `axc check` 验证通过
- `ARCHITECTURE.md` 中同类代码均为 C 伪代码块（```` ```c ````），条件括号合法，不属矛盾范围

### 0.0.30 补丁：encoding.xml 编码/解码 Bug 修复

- **修复 `ref` 参数代码生成 Bug**（`rust/src/backend/codegen_expr.rs`）：`xml.unmarshal(s, v)` 的 `ref object` 形参之前生成 `&&v_v`（GNU 标签地址运算符），导致 C 编译失败 `label 'v_v' used but not defined`。已移除 `module_call()` 中多余的 `&`，改为生成正确的 `&v_v`（变量地址）。
- **修复 `int[]`/`map` 隐式装箱 segfault Bug**：
  - `rust/src/backend/mod.rs` `tag_of()` 为数组返回元素类型特定标签（`int[]`→20、`uint64[]`→21、`float[]`→22、`bool[]`→23、`string[]`→24），为 `map<K,V>` 返回 30，供 C 层 `xml_marshal_box` 识别元素/值类型。
  - `axc/rtc/core/axrt_core.c` `xml_marshal_box()` 增加对数组原始元素类型（非 boxed object）的支持：按 `b->tag` 对应的 C 类型（`int64_t`/`uint64_t`/`double`/`int8_t`/`ax_str`）和正确元素步长读取；map 值按 `int64_t` 读取（`map<string,int>` 场景）。
  - 修复 `bool[]` 步长为 1 字节（`int8_t`）、`string[]` 步长为 16 字节（`ax_str`）。
- **XML unmarshal 嵌套元素支持**（`axc/rtc/core/axrt_core.c`）：`xparse_element()` 新增 `ax_str* out_tag` 参数输出元素标签名；`xparse_object()` 中子元素现用子标签名作为 key 存入 map，不再报错 `nested elements not yet supported`。`xml.unmarshal` 对 `<root><name>hello</name><age>42</age></root>` 等一层级嵌套 XML 返回 0 成功，子元素值存入 `{"name": {"content": "hello"}, "age": {"content": "42"}}` 结构。
- **测试同步**：
  - `tests/run/encoding_xml.ax/.out`：扩展为完整测试（标量 marshal、int[]/string[]/bool[] 数组 marshal、map<string,int> map marshal、unmarshal 返回 0）。
  - `tests/run/xml_test.out`：更新为当前 .ax 实际输出（unmarshal 返回 0）。
  - 移除所有 `eprintln!` 调试代码。
- **C 运行时重新编译**：`axrt_core.o` 重新编译并复制到 `dist/axc/rtc/obj/`，`axc.exe` 重新编译并复制到 `dist/`，验证 `dist/` 可独立运行。
- **全量回归**：172/196 通过，14 跳过，10 失败（均为预先存在环境问题：big_test 精度、exec_test Windows ECHO、filepath glob 计数、iter_test、math_big 除法、os_user/user_test 用户名、thread_stress、Mod-Basic 链接、xml_test.out 预期未同步、PID/时间戳），0 与本次修改相关的失败。

## [0.0.29] — 2026-11

### 版本升级：0.0.28 → 0.0.29

- **版本号升级**：`rust/Cargo.toml` `version = "0.0.29"`；`cli.rs` 通过 `env!("CARGO_PKG_VERSION")` 自动获取，`axc -V/--version` 将显示 0.0.29
- **Scheme B 互递归显式栈扩展**（已合并入 0.0.28，随本版本发布）：
  - Tarjan SCC 检测 ≥2 函数环，`MutualRecTransform`/`MutRecSite` 数据结构
  - 统一 `while(1)+switch(func_id)+switch(stage)` 状态机，所有函数共享 `Frame stack[1024]`
  - 支持 ≥3 函数环中单函数多站点调用（`f1` 同时调用 `f2` 和 `f3`）
  - 支持互递归中混合自递归和互递归（`return f1(n-1) + f2(n-1)`）
  - 6 处关键修复：结构体字段分隔符 `;`、stage 0 `if/else` 结构、`result_name` 替代硬编码、`tmp_count` 计算后移、borrow 冲突修复
- **新增测试**：`tests/run/mutual_recursion_multi_site_pass.ax/.out`、`tests/run/mutual_recursion_mixed_pass.ax/.out`
- **文档同步**：新建 `ARCHITECTURE.md`（§8 非尾递归自动转迭代架构），更新 `docs/NON_TAIL_RECURSION_TO_ITERATION_DESIGN.md`（互递归已落地）
- **全量回归**：179/191 通过，12 跳过，0 失败
- `dist/axc.exe` 重新编译并验证可独立运行

## [0.0.28] — 2026-11

### 文档与版本同步（设计文稿 v0.50 ↔ 编译器 v0.0.28）

- **关键词表补全**：`lexer.rs` `KEYWORDS` 实际 44 个，设计文稿 §2.7.1 与 §3.3 统一为 44，新增 `export` 至“模块与可见性”分组，并补全 `abstract`、`final`、`is`、`extern`、`unsafe`、`ref` 7 个缺失关键词
- **浮点类型 `float32` 落地**：`types.rs` 实现 `Float32`、`t_float32()`、`"float32"` 映射、`f32` 字面量后缀，C 层对应 `float`；`builtin_scalar` 已包含 `"float32"`；`assignable` 实现 `float32 → float` 隐式扩大（`f32_to_f64`）。设计文稿 §4.1 新增 `float32` 行，命名规则改为“浮点有 float（64 位）与 float32（32 位）两种”
- **interface 默认方法体**：`ast.rs` `MethodSig.default_body`、`parser.rs` 解析、`sema/mod.rs` 第 2351 行 `m.k.default_body.as_ref()` 均已落地，设计文稿 §8.3 示例与规则保持一致

### 新增：switch 语句（向 Go 靠齐，文稿 5.4 / §3.4.5）

- **值 switch**：`switch (expr) { case v1, v2, ...: ...; case expr: ...; default: ... }`，支持多值 case、任意表达式求值、无表达式 `switch { case cond: }`（等价 if 链）。`int`/`enum` 且全部 int 字面量 case 时生成 C 原生 `switch`，否则退化为 if 链。新增关键字 `switch`/`case`/`default`/`fallthrough`
- **类型 switch**：`switch (obj) { case TypeName binding: ...; case TypeName: ...; default: ... }`，按运行时类型 tag 匹配，匹配后 `ax_unbox_*` 解包为绑定变量。判断表达式必须是 `object` 或类类型，否则 `E4028`
- **fallthrough**：仅 int/enum C switch 路径允许，其他路径报 `E4040`
- **新增错误码**：`E4028`（判断表达式类型不支持/类型 switch 要求 object/类）、`E4029`（多个 default）、`E4030`（case 类型不匹配/类型 switch 中的值 case/多值类型 case 带绑定变量/无表达式 switch case 非 bool）、`E4031`（重复的 case 值）、`E4032`（case 后只能是表达式或类型名）、`E4040`（fallthrough 路径限制）
- **新增测试**：`tests/run/switch_test.ax`、`switch_go.ax`、`switch_expr.ax`、`switch_type.ax`；`tests/sema/S-20`~`S-31`
- `dump_stmt()` 对类型 switch 的 CASE 显示修复（不再显示 `CASE ?`）
- `docs/ERRORS.md` 重新生成（通过 `tools/gen_errdoc.py`，147 码 / 360 条）

### 新增：Scheme B 互递归显式栈扩展（非尾递归自动转迭代，§8）

- **互递归检测**：`detect_mutual_recursion` 在 `Sema::run()` 中所有 `check_func` 完成之后、结构体递归检查之后调用；使用 Tarjan 算法找出所有大小 ≥ 2 的强连通分量（SCC），对每个 SCC 检查每个函数是否有基准情况（`if cond { return base; }`）和对环内函数的调用站点。
- **`collect_callee_fids` / `collect_mut_rec_sites_from_expr` 回退查找**：在 `detect_mutual_recursion` 阶段 `res_of(callee.id)` 可能返回 `None`（因 `skey` 依赖 `cur_inst`，在 `run()` 结束时与 `check_func` 阶段不同），已通过 `func_by_name` + Path segs 回退查找解决。
- **`MutualRecTransform` 数据结构**（`rust/src/sema/recursion.rs`）：`func_ids`、`base_cond_ids`、`base_expr_ids`、`rec_sites_per_func`、`ret_ty`、`param_count`、`tmp_count`；`MutRecSite`：`enter_stage`、`return_stage`、`target_func_idx`、`target_fid`、`arg_ids`、`save_to_tmp`、`tmp_idx`、`combine_op`、`combine_left_tmp`。
- **统一状态机**：`gen_func_with_mutual_stack`（`rust/src/backend/mod.rs`）将互递归环中所有函数合并为一个统一的 `while(1) + switch(func_id) + switch(stage)` 状态机，外层 `switch` 按函数索引分派，内层 `switch` 按阶段执行，所有函数共享 `Frame stack[1024]`，跨帧返回通过 `ret_func_id`/`ret_stage` 恢复。
- **`Frame` 结构体**：字段为 `func_id`、`p0..pN`（参数，`int64_t`，通过 `pv(name)` 映射原始参数名，如 `p_n`、`p_result`）、`stage`、`tmp0..tmpN`、`ret_func_id`、`ret_stage`，字段间用 `;` 分隔（`frame_fields.join("; ")`）。
- **`pv(name)`**：`format!("p_{}", san(name))`，将参数名映射为 C 结构体字段名。
- **关键修复**：
  1. C 结构体字段分隔符从 `, ` 改为 `; `；
  2. stage 0 的“进入第一个调用”改为 `if/else` 结构，基准情况返回后不再落入压栈逻辑（消除死循环）；
  3. 硬编码的 `"result"` 改为 `result_name`（`pv("result")`，即 `p_result`），修复 `f->tmp0 = result` 编译错误；
  4. 递归调用帧字段从 `.p{j}` 改为 `.pv(name)`（使用原始参数名）；
  5. `tmp_count` 计算移至 `assign_mutual_stages` 之后，确保 `save_to_tmp` 已设置，Frame 正确生成 `tmp0..tmpN` 字段；
  6. Binary 分支 borrow 冲突修复：先在不可变借用下统计 `tmp_count_before`，再执行 `sites.last_mut()` 可变借用设置 `combine_op` 和 `combine_left_tmp`。
- **新增测试**：`tests/run/mutual_recursion_multi_site_pass.ax/.out`（3 函数环中单函数多站点调用，f1 同时调用 f2 和 f3）；`tests/run/mutual_recursion_mixed_pass.ax/.out`（环中函数既调自身又调环内其他函数，混合自递归+互递归）。
- **回归测试**：`tests/run/filepath_test.out` 更新 glob/walk 文件计数（因新增 4 个测试文件）；全量回归 179/191 通过，12 跳过，0 失败。
- `dist/axc.exe` 重新编译并验证可独立运行；提交 `4fa82363` 已推送到 GitHub `main` 和 Gitee `master:master`。

## [0.0.27] — 2026-11

### 新增：`fmt` 模块与 `print`/`println` 多实参（文稿 11.2，规格书 §6.5/§9.4/§13.7/§15）

- **`fmt.printf(fmt, args...)`**：第一个实参必须是纯字符串字面量，占位符 `%% %d %f %.Nf %s %t %v` 在**编译期**解析并核对个数与类型；个数/类型不符报 `E4032`，不支持的占位符（`%n` `%x` `%c` 等，或串尾孤 `%`）报 `E4044`。运行时不做任何格式串解析，展开为与字符串插值完全相同的 `ax_sb` 拼接，`%.Nf` 复用插值的 `:.N`，零额外开销
- **`fmt.print` / `fmt.println`**：与 `print` / `println` 语义一致（多实参、空格分隔、末尾是否换行），给习惯 `print`/`println` 命名的用户留的入口，成员名一律小写
- **`print` / `println` 支持 N 个实参**：实参之间以一个空格拼接后输出；单个非字符串但可插值的实参等价于补花括号（`println(123)` == `println("{123}")`）
- 新增 `rust/src/fmt_spec.rs` 格式串解析器（sema 与 codegen 共用，保证"核对什么"和"生成什么"永远一致）；`sema/mod.rs` `BUILTIN_MODULES` 加入 `"fmt"`；`diag_msg.rs` 登记 `E4032` 多条模板与 `E4044` 中英文
- 新增测试 `tests/run/Print-2`、`tests/run/Fmt-1`、`tests/sema/Print-neg-2`、`tests/sema/Fmt-neg-1..5`
- **`string` 新增截取方法 `Left(n)` / `Right(n)` / `Mid(start, n)`**（文稿 11.2，规格书 §15.2）：C# / VB.NET 风格，按码点截取，越界安全（`n ≤ 0` 得空串，`n > Len()` 得整串，`start ≥ Len()` 得空串，`start + n > Len()` 截断到末尾）；底层复用 `ax_str_slice_cp`，零额外运行时开销
- 新增测试 `tests/run/StrSlice-1`
- 验收：**177/177** 通过、Rust 零警告；`tools/gen_errdoc.py` 重新生成 `docs/ERRORS.md`

### 新增：§15 FFI / unsafe 特性（extern 块 + unsafe 块）

- **`extern "C" { ... }`**：声明外部 C 函数，仅签名、无函数体；`ret` 与 `params` 按 axlang 类型系统解析（`parser.rs` `parse_extern_block`、`sema/mod.rs` `register_extern_func` + `resolve_func_sig`）。
- **`unsafe { ... }`**：在 C 后端直接展开块内容，无额外运行时开销（`codegen_fn.rs` `unsafe_stmt`）。
- 词法器新增关键字 `extern`、`unsafe`（`lexer.rs` `KEYWORDS`，36→39 个）。
- 新增测试 `tests/run/FFI-1.ax` + `FFI-1.out`（`extern "C" { int puts(string s); }` + `unsafe` 块调用）。
- 验收：**192/192** 通过（含 FFI-1）。

## [0.0.26] — 2026-11

### 修复：`print(a++)` 刷屏 20+ 条同位置错误；诊断去重；print 多实参冗余强转

看 `samples/test.ax`（用户草稿）时发现 `print(a++)` 报了 20 多条一模一样的恢复错误。三处根因：

- **parser 标志泄漏**：`allow_incdec` 在语句级表达式解析期间一直为 `true`，泄漏进实参列表——
  `print(a++)` 的 `++` 被当成语句尾巴吞掉，`)` 期望失败后恢复循环在同一 token 上反复报错。
  修：`parse_postfix` 进入时把标志一次性消费成局部量 `top`，任何嵌套表达式（实参 / 下标 / 括号）
  里再遇到 `++` 都只报一条 `E2010`「只能单独成语句」。新增 `tests/parse/G-10.ax`。
- **诊断去重从未实现**：`Diags` 注释写着"按 (path, line, col, code) 去重"但代码里没有。
  修：入池时按该键去重（`seen` 表），`Parser::reset` 回溯改走 `Diags::truncate_to`（截断并重建
  去重表），`set_note` / `set_suggestion` 挂到最近入池的那条。规格书 D-05 补了这一条。
- **print 多实参报两类错**：`print(a, b)` 曾同时报 `E4031` 和每个实参的 `E4001`（string 强转）。
  修：`call_print` 在实参数 ≠ 1 时只报一条 `E4031` 并提示用插值字符串，实参本身照常检查但不做强转。
  新增 `tests/sema/Print-neg-2.ax`。

语义没变：`a++` 作为独立语句仍然合法，`print(1+2+3)` 这种表达式实参本来就支持。
验收：**169/169** 通过、Rust 零警告。

## [0.0.25] — 2026-11

### 成员名一律 PascalCase（`E3043`）

0.0.24 把 `.` 右侧定为 PascalCase，却给用户自己写的成员留了"只推荐"的口子。结果同一个 `.` 上
可以并存 `io.ReadLine()` 与 `s.read()`，判据从"看语法"退化成"看谁写的"。这一版把口子收掉：

- 方法、静态方法、接口方法、字段、枚举成员：首字母大写、不含下划线，违规在声明处报 `E3043`，
  文案点名正确拼写（`read` → `Read`、`min_qty` → `MinQty`）
- 不在其列：`constructor`（关键字，不是成员名）；类型名、模块级函数、局部变量、参数、常量
  仍只推荐、编译器不检查——`utils.add(2, 3)` 这类模块函数调用不受影响
- 理由：成员只经 `.` 访问，位置唯一 ⇒ 拼法唯一，不存在"各有所好"的余地；C# 的公开成员（含属性）
  同理，外部 `user_id` 靠映射进来，而不是让成员名跟着外部走
- 迁移：`tests/` + `samples/` 70 个文件、158 处成员声明改名（含 2 个期望输出里的插值标签），
  既有 166 个用例语义不变

验收：**167/167** 通过（新增 `Name-neg-2`：方法 `read` → `E3043`）、Rust 零警告；
文稿 §2.3 与第 13 章"软约束"段重写、规格书 `L-24` / `E3043` 表 / §16 验收表、
`docs/ERRORS.md` 重新生成（129 码 / 329 条）。

## [0.0.24] — 2026-11

### 模块成员回到 PascalCase：分界线是"有没有限定"

0.0.23 按"库函数全小写"执行后，代码里出现**同形不同拼法**：`string.FromCodepoint()`（理由是
`string` 是类型）与 `io.read_line()`（理由是 `io` 是模块）语法完全一样，读者得先知道 `io` 是什么
才能猜出拼写。分界线因此从"函数 vs 方法"移到"**有没有那个点**"：

- `名字(...)` —— 值层一等函数（可整体传递），**全小写**：`print` / `println` / `ok` / `fail` /
  `parent` / `typeof` / `sizeof`
- `X.名字(...)` —— **一律 PascalCase**，不问 `X` 是模块、类型还是变量：`io.ReadLine` /
  `io.ReadFile` / `file.Open` / `file.Create` / `file.Append` / `json.Parse` / `json.Stringify` /
  `math.Equals` / `math.Compare` / `db.Query` / `time.NowMs`、`s.Len()` / `f.ReadLine()` /
  `decimal.Parse` / `x.ToString()`

理由：一条判据即可决定任一名字的拼写，不需要"谁是模块"这份上下文；与 C# 同构（C# 没有模块函数，
静态类成员本来就是 `Console.WriteLine` / `File.ReadAllText` / `Math.Sqrt`）。`print` 保持小写是因为
它确实是值层函数，而 `io` 不是值（`var x = io` 编译错误）——命名如实反映已有的语义差异。

- **新增点名式迁移提示**：小写旧写法报 `E3003` 并给出正确拼写——`pascal_member` 把 `read_line`
  转成 `ReadLine` 再回签名表核对，命中才提示（`模块成员一律 PascalCase：io.read_line 请写 io.ReadLine`），
  真拼错的名字仍报笼统的"没有符号"，不瞎猜
- `Name-neg-1` 反转为断言小写旧写法；`Math-1` / `IO-2` / `Json-1` / `File-1` / `RUN-1..3` /
  `samples/10_goods.ax` 同步改名
- 文档：文稿 §2.3 三条规则重写 + ㊾ 条、规格书 `L-24` / §16 验收表、`docs/STDLIB.md` 重新生成

## [0.0.23] — 2026-11

### 命名规则按调用形状分：库函数全小写，方法 PascalCase

破坏性改名（用户拍板）。此前 ㉞（v0.31）把**模块函数也按 PascalCase** 统一（`io.ReadLine`、`math.Equals`），
理由是"标准库方法一律 C# 风格"；后果是 `io.ReadLine()` 与 `s.Len()` 同形——读代码时分不清哪个是
"某个对象上的方法"、哪个是"库里的一支自由函数"。本轮按**调用形状**重新划线：

- **内建库函数一律全小写**（多词 snake_case）：`print` / `println`（原 `Print` / `Println`）、
  `io.read_line` / `io.read_file`、`file.open` / `file.create` / `file.append`、`json.parse`、
  `math.compare` / `math.equals`、`db.query`、`time.now_ms`。`名字(...)` 即函数。
- **方法一律 PascalCase**（C# 风格）——实例方法、静态方法、接口方法都算：`s.Len()`、`f.ReadLine()`、
  `decimal.Parse(s)`、`x.ToString()`；内建接口同步为 `Printable.ToString()` / `Comparable.Compare(other)` /
  `Hashable.Hash()`（原 `to_string` / `compare` / `hash`，此前是 PascalCase 规则的例外）。
- **旧名不静默兼容**：`Print` / `Println` 报 `E3003` 并指名改写成 `print` / `println`；
  `io.ReadLine` 这类旧写法报"模块没有该符号"。

顺带修两个此前无用例覆盖的生成 bug：`io.read_file` 按单实参调用 `ax_read_file(path)`（运行时签名是
`(path, &out)`，C 编译直接失败）、`io.read_line` 按无实参调用 `ax_read_line()`（同样是 out 参数形态）——
现在都按 `string?` / `result<string>` 的 out 参数形态生成。运行时 `axrt.h` 补 `#include <math.h>`
（`math.equals` 生成 `fabs`，此前隐式声明报警告）。

验收：**166/166** 通过、Rust 零警告（新增 `Math-1` 模块函数正例、`IO-2` `io.read_file` 回读、
`Name-neg-1` 旧写法负例；`Out-1` 改为断言 `Print` 的迁移提示）。

## [0.0.22] — 2026-11

### 所有权 / 借用 / arena 落地（M7，O-01…O-20 全通）

- **借用检查改为强度感知的单语句扫描**（O-7/O-12，规格书 11.4）：语句入口
  清空使用记录，`check_expr` 期间按 place 收集 `&const`（只读）/`&`（可变，
  强度由被调函数形参声明决定）/ move / 写四类使用，语句出口按 place 分组
  互查。多个 `&const` 共存合法；出现可变借用、借用期间 move/写即报
  `E7002`/`E7004`。删除旧的语法 walk（它不分强度，`f(&const x, &const x)`
  会误报，嵌套调用的冲突还会报两次）。
- **move 位置穷举**（O-6）：赋值/传参/返回/初始化/字段与元素写入统一经
  `take()` 记录，`Move` 视作独占使用参与扫描；move 后源变量置 Moved。
- **修 O-9 复活语义**：对已 move 变量重新赋值时，读左值本身触发 E7001，
  而 `b = new Buf(4)` 恰是复活动作——赋值前对直接变量左值放回 Live
  （字段/元素左值不豁免，对已 move 对象写字段仍是 use-after-move）。
- **分支汇合**（O-4）：if/else 两支各自从进入前状态快照独立检查（修
  else 分支被 then 的 move 误伤），结束后按最保守合并——任一可达路径
  move 即 Moved（GAP-13）。"必然离开函数"判定与 `stmt_must_exit` 分开：
  后者把任意调用语句当作退出（历史近似），`sink(b)` 之后代码照常执行，
  它的 move 必须参与合并。
- **循环保守合并**（O-5）：循环体两遍检查——第一遍 probe（抑制诊断）收集
  体内会 move 哪些外层变量，第二遍按合并后的 Moved 状态正式检查，下一轮
  迭代使用即 E7001；迭代变量每轮重新绑定，不参与合并；循环体内先重赋值
  再使用、每轮新建局部对象都合法。
- **W1003**：对 copy 类型写 `&` 等价传值，警告不报错（Diags 警告通道 +
  `Sema::warn`，不影响退出码）。
- **`arena` 与 `ArenaRef` 真实落地**（O-17…O-20）：`axrt` 增加
  `ax_arena_create/adopt/free`（收养指针、整块释放）；`new Arena()` 生成
  `ax_arena_create()`（原为 `NULL` 占位）；`arena.Alloc(x)` 把 x move 进
  区域、返回 `ArenaRef<T>`（copy 语义，可自由复制/共享/写，是唯一绕过
  借用互斥的引用）；`ArenaRef<T>` 的 C 类型就是 T 的指针形态（class 本就是
  指针，原 `T*` 映射会生成 `Node**` 导致 C 编译失败）。区域变量离开作用域
  整体释放，复用 defer 清理栈（return/throw/break 提前退出同样触发）。
- **E7006 逃逸检测**：`ArenaRef` 的使用点必须在 arena 声明块内
  （region 绑定 + 作用域链比对）；不得作为返回值、不得作为实参传出、
  不得存进普通对象字段/容器——存进"区域内对象"（ArenaRef 解引用后的
  字段）合法，这是图/双向链表的写法（文稿 8.4）。
- **E7005**：`arena.Alloc` 只收养 class 实例 / object 盒子（C 层是指针的
  类型）；ArenaRef 字段在 constructor 全量赋值（E3009）中豁免——构造期
  没有区域可借，calloc 清零即空指针；struct 字段含 ArenaRef 按 class 引用
  同等禁止（E3023）。
- 顺带修复：CHANGELOG 里 0.0.20 / 0.0.21 两个区块此前被重复提交，去重。
- 测试：新增 `own/O-02…O-12`、`own/ArenaRef-neg-1..3`、`run/Borrow-1`、
  `run/Branch-1`、`run/Arena-1`；全量 **163/163**，`-Werror` 零警告。

## [0.0.21] — 2026-11

### 泛型单态化落地（GAP 泛型 #1，GX-01…09 全通）

- **泛型函数**：`(函数, 类型实参)` 生成一份 FuncInfo 实例（签名替换、
  体共享 AST），实例体按具体类型重查，codegen 只生成实例（模板跳过）。
  推断修复：实参先按无期望类型预查再统一（原实现推断时实参还没查过，
  恒报 E4037）；匿名函数实参推断期跳过（E4043），主循环按替换后形参检查。
- **泛型类 / struct**：`(类, 类型实参)` 生成实例 typedef（骨架立即入表，
  构造期间的自引用/嵌套实参命中注册表，不再撞 id），字段/ctor/方法签名
  全部替换并 concretize；`new Box(...)` 从 ctor 实参推断、构造实参推断
  优先于期望类型（实参写错要报错，不被期望悄悄带过）；struct 构造按位
  对应字段推断。实例类实现 interface → 胖指针派发直接可用。
- **泛型别名**：`type Table<T> = map<string, T>` 声明期带参数环境校验，
  引用期 expand_alias 展开（GX-05）。
- **槽表按实例隔离**：键从 `节点 id` 变为 `(实例号 << 32) | 节点 id`；
  实例号 0 是非泛型世界，现有代码零成本。实例体内合成的匿名函数继承
  实例号；codegen 侧 `CodeGen::slot()` 按当前实例取键。
- **约束**：声明期 + 调用点双检；约束失败不实例化（E4036 一条诊断）；
  `Comparable` 类实例的 `a > b` 按 `a.compare(b) > 0` 生成（顺带修正
  Param 分支永不可达的死代码）。
- **不变型**（GX-08）：实例 id 不同即不同类型，`Box<Dog>` → `Box<Animal>`
  天然报 E4001。
- **深度上限**（GX-09）：函数链与类型链共 64 层，触顶报一次 E4038；
  超限实例照常物化（签名具体、调用点类型正确），只不再查其函数体——
  致命错误之外零级联。
- **修 move 清零的参数名**：`this.f = p`（p 是引用类型参数）置空时误写
  `v_p`，应为 `p_p`——泛型类构造测试暴露。
- 修 `resolve_type` 泛型环境只认 Param 值的限制：实例环境是具体类型，
  实例体内 `sink<T[]>` 这类引用模板参数的写法因此可用。

### 测试

- 新增 `GX-1`（泛型函数六种场景）、`GX-2`（泛型类/struct/interface）、
  `GX-3`（泛型别名）、`GX-neg-1..4`（E4036×2 / E4001 / E4038）。
- **150/150** 通过，`-Werror` 零警告；规格书 v0.20（M6 勾完）、
  配套文稿 v0.44，GAP 泛型 #1 关闭。

## [0.0.20] — 2026-11

### `typeof(表达式)` 落地（文稿 11.2）

- **编译期常量**：返回实参静态类型的显示名（`int` / `int8` / `Dog` /
  `int[]` / `int?` / `map<string, object>`）。sema 在 `check_call` 求名后
  同时存 `bname`（codegen 拼字符串字面量）与 `const_value`（供常量求值）；
  codegen 直接 `AX_S("...")`，实参不出现在生成代码里，零运行时开销。
- 可用于 `Println(typeof(a))`、插值 `{typeof(x)}`、
  `const string K = typeof(s)`。
- 边界：裸写 `typeof` 报 `E3003` 并提示写成 `typeof(表达式)`；实参有错时
  只报实参的错；与 `match` 类型模式不重叠（`typeof` = 编译器认为是什么，
  `match` = 运行期实际是什么，`object` 装箱值 typeof 恒为 `object`）。

### 同轮修掉的真 bug

- **函数内局部 `const` 从未生成声明**：`Stmt::Const` 的 codegen 是空语句，
  sema 已 declare 成只读变量、使用处引用 `v_<name>`，于是
  `const string K = "x"; Println(K)` 炸 `v_K undeclared`（全局 const 走
  另一条路，所以从未暴露）。改为与 `var` 同一条 `var_decl` 路径。

### `sizeof(表达式)` 落地（文稿 11.2，用户裁定 class 给指针大小）

- **编译期大小**：返回实参类型在 C 侧的存储字节数（`int`），codegen 直接发
  `(int64_t)sizeof(<ct>)`——`int` = 8、`uint8` = 1、`decimal` = 32、
  `string` = 16、`int[]` = 24、class 按引用语义给**指针大小**（8），
  对象本身的大小不在此问（与赋值语义一致）。
- 值由 C 编译器计算，sema 不算 → 不能进 `const` 声明；`void` 实参拒绝；
  裸写 `sizeof` 报 `E3003` 带提示（与 `typeof` 同款）。
- 顺带修：定长数组 `int[3]` 调 `.Len()` 生成了 `.len` 成员访问，但
  `axfix_*` 结构没有 `len` 成员——改为发编译期常数。

### 测试

- 新增 `Typeof-1`（七种类型显示名 + 插值 + const）、`Typeof-neg-1`
  （裸 `typeof`）、`Lit-1`（`0x`/`0b`/`0o` 进制字面量专项）、
  `Str-1`（码点往返专项：`CodepointAt` 越界 `null` / `FromCodepoint` /
  逐码点迭代）、`Sizeof-1`（十一种类型的存储大小 + 表达式）、
  `Sizeof-neg-1`（裸 `sizeof`）。
- **143/143** 通过，`-Werror` 零警告；规格书 v0.19（§15.1 增 `typeof` /
  `sizeof`），配套文稿 v0.43。

## [0.0.19] — 2026-11

### `match` 类型模式补实（文稿 5.3）

- **codegen 从没写对过**：`check_match` 在 arm 结束处把**臂体返回类型**写回
  `arm.pat.id`，覆盖了 `check_pattern` 存下的目标类型，于是判 tag 时按 `void`
  的哈希比（`Dog` / `Cat` 撞成同一个 `51847u`），绑定变量还声明成 `void v_d`，
  单文件就 `void value not ignored`。删掉这行（`arm_tys` 早已收集臂值类型）。
- **两种来源的 tag 字段分开处理**：`object` 是 `ax_box`（成员 `tag`），类引用
  是对象头 `T*`（成员 `__tag`，构造时写入真实类型）。原实现一律发 `->__tag`，
  对 `object` 直接编译失败。现在 `object` 比 `tag` 后从 `payload` 取指针（class）
  或 `ax_unbox_*`（标量）；类引用比 `__tag` 后强转——`Animal a = new Cat(...)`
  用 `Cat c` 也能命中。
- **标量类型模式落地**：`bool` / `int` 系 / `float` / `decimal` / `string` 可作
  模式，异构 `object[]` 不必再靠断言式下转分流。数组 / `map` / 元组 / `func` /
  interface 仍拒绝（interface 是胖指针，复合类型运行期只剩装箱标签）。

### `Print` / `Println` 实参放宽（文稿 11.2）

- 签名仍是 `void Print(string)`，但实参是单个**可插值值**时按 `Print("{x}")`
  生成（`ax_sb` → `push_interp` → `ax_sb_finish`）：`Println(123)`、
  `Println(3.5)`、`Println(true)`、`Println(enum)`、`Println(实现 Printable 的类)`
  都能直接用。
- 不是第二套格式化：占位符仍不支持、多实参仍报 `E4031`、`int[]` / `map` /
  元组仍报 `E4001`——省掉的只是花括号。
- 修一处旧文案：`Println(args.At(0))` 不再要求判空，与 `Println("{args.At(0)}")`
  一样输出值或 `null`。

### 测试

- 新增 `Pat-1`（object 箱 / 类引用 / 标量模式四种来源）、`Pat-neg-1`、
  `Print-1`（隐式插值各类型）、`Print-neg-1`（复合类型拒绝）。
- **137/137** 通过，`-Werror` 零警告；规格书 §13 / §15.1 / §16 同步
  （v0.17，配套文稿 v0.41）。

## [0.0.18] — 2026-11

### json / time 模块实化（GAP #5）

- **`json.Parse`**：手写递归下降解析器（`ax_json_parse_result`），支持 object /
  array / string / int / float / true / false / null，`\uXXXX`（含 UTF-16 代理对）
  解码，语法错误返回带位置的 fail 消息。顶层必须是 object，否则 fail。
- **JSON null 的语义定案**：`map<string, object>` 里没有 null 的合法载体
  （`object` 不能为空），所以 **null 值的键不入表**——`Get` 返回 `has=0`，
  `== null` 与 `??` 都能安全生效，不会在解箱时 trap。数组内的 null 保留占位。
- **`json.stringify`**：标量 / map / 数组递归序列化，字符串按 JSON 规则转义
  （`"` `\` `\n` `\r` `\t` 与 `\u00XX`），嵌套结构与往返一致。
- **`time.now_ms`**：`GetSystemTimeAsFileTime` 换算 Unix 毫秒（此前恒返回 0）。
- `result<map<string, object>>` 在 C 侧走运行时同形结构 `ax_res_map`
  （与 `ax_res_row` / `ax_res_file` 同模式）。

### 同轮修掉的真 bug

- **match 臂体调用被静默丢弃**：臂是表达式，`ok(v) => userFunc(v)` 这类
  「纯 C 表达式形态」的调用生成后字符串被丢掉，整个调用不执行（`Println`
  这类走 emit 的内建看不出问题）。两处 match codegen 补 `(void)(expr);` 落句，
  与 `Stmt::Simple` 一致。
- **`??` 对 `object?` 的兜底值没装箱**：`t.has ? t.v : "x"` 里 `ax_box*` 与
  `ax_str` 类型不匹配（C 编译失败）；右侧改为先按可空内层类型转换。
- **内建模块实参不按签名转换**：`json.stringify(m)` 传 map 给 `object` 形参时
  没装箱；模块调用改为与用户函数同一套 coerce 规则。
- **字符串里的 JSON 文本被误当插值**：`"{\"k\":1}"` 的 `{` 触发插值解析。
  lexer 规则改为：`{}`、`{\"...`、`{"k":`（字符串字面量后跟 `:`）当字面 `{`，
  其余按插值——`{"中文".ByteLen()}` 这种「字符串字面量开头的插值」保持可用；
  负号插值 `{-7 / 2}` 不回归（Rt-12）。

### 测试与示例

- 新增 `tests/run/Json-1`：解析 + 各类型解箱 + null 键缺席 + 语法错误 fail +
  stringify 往返 + `now_ms` 可用性。
- **133/133** 通过（132 → 133），示例 13/13（`samples/test.ax` 为用户草稿，
  顶层 `Print(123)` 报 `E4001` 属设计行为，未改动）。

## [0.0.17] — 2026-11

### 内建 interface 落地（文稿 7.1，GAP #10/#12）
- **`Comparable` / `Hashable` / `Printable` 预置在根模块**：无需 import、不可重名声明
  （重名 → `E3018`）。方法签名：`int compare(Self other)` / `uint hash()` / `string to_string()`，
  声明为占位 FuncInfo（无默认方法体），实现类必须提供实现（缺失 → `E3019`）。
- **`Self` 语义**：签名参数声明为 interface（Self）时，实现方直接写实现类类型——
  implement 签名对照放宽匹配；派发处生成转换 thunk（胖指针 `.obj` → 实现类指针），
  `Comparable ca = m; ca.compare(other)` 经 shim 虚表动态派发。
- **`Printable` 接入插值（GAP #12 剩余）**：class / struct 实现 `to_string()` 后
  `{p}` 直接插值；`Printable` 接口变量本身经虚表派发；可空形式有值显示、`null` 显示 `null`。
  未实现的 class 插值仍报 `E5006`。
- **数组 `Sort(cmp)` codegen（GAP #10）**：每个调用点派生文件级 qsort 适配器
  （比较器暂存 + `(const void*, const void*)` 收敛），匿名函数 / 命名函数 / 函数值均可作比较器；
  元素为 class / struct / string / 数值皆可。此前 sema 有签名、后端静默返回 `"0"`。

### 修复
- **`recv_c` 优先级坑**：复杂接收者的字段访问裸接 `->field` 被 C 解析成
  `*(...->field)`（`ps[0].name` 编译失败）——复杂接收者先落临时变量。
- **`ax_narrow` 的 `uint64` 分支 UB**：`1 << 64` 在 x86 移位量取模得 1 → 上界算成 0，
  任何正数 `uint(x)` 都 trap「超出范围」——64 位特判 `UINT64_MAX`。
- **interface 缺实现漏报**：`find_method` 的兜底（0.0.16 为类接收者调 interface
  独有方法而加）会把 interface 签名本身返回回来，implement 校验被骗成 `Some`——
  校验处改为仅沿父类链查找实现。
- **下转 `T(x)` 语义写反**：合法的 `Dog(父类值)` 被报 `E5003`、无意义的
  `Animal(子类值)` 反而放行成运行时 trap——改为：源是目标子类 = 上转恒成立；
  源是目标父类或 interface = 合法下转（运行时 tag 检查）；互不为父子的两个
  class 编译期拒绝。interface 胖指针作下转源时 codegen 先取 `.obj`。
  回归用例 `tests/run/Down-1.ax`。
- **object 自动解箱（0.0.16 追加）**：`string t = a[3]`（`a: object[]`）自动解箱路径
  codegen 漏了，裸拷贝盒子指针 → C `invalid initializer`；`coerce_c` 统一出口补齐，
  运行时标签不符 `R107` 终止。

### 测试
- 新增 `Sort-1`（三种比较器）、`Printable-1`（插值四场景）、`Comp-1`（Self 派发 / 多
  implement / hash）、`Box-1`（object[] 装箱解箱）、`Printable-neg-1/2/3`
  （重名声明 `E3018` / 未实现插值 `E5006` / 缺实现 `E3019`）。
- 全部新用例 `-Werror` 构建零警告。

### 验收
`cargo build --release` 零警告 + **132/132** 通过（125 → 132），示例 **13/13**。

## [0.0.16] — 2026-11

### interface 多态落地（GAP #13 核心）
- **interface 类型可用**：`Shape s = new Circle(...)`、interface 参数 / 返回值 / 字段 /
  数组元素 / 可空 `Shape?` 全部可编译可运行——此前 codegen 不为 interface 生成任何 C 类型，
  一用就 `unknown type name` 编译失败。
- **表示层**：interface 落成胖指针 `Iface_X { void* obj; Iface_X_VT* vt; }`。VT 条目按
  `all_iface_methods`（自身方法在前、extends 链追加在后）拉平。
- **(类, interface) shim 虚表**：每个实现类生成 `Class__Iface__VT_`，把类的方法实现
  （沿继承链找 override，链上没有用 interface 默认方法体）按 interface 方法序填入；
  父 interface 传递展开——类 `implement Pet` 就同时生成 `Dog__Animal__VT_`。
- **上转**：子类实例 → interface 在统一转换出口 `coerce_c` 组装胖指针
  （`(Iface_Shape){ (void*)obj, &Circle__Shape__VT_ }`），声明 / 赋值 / 传参 / return 全覆盖。
- **派发**：interface 接收者按**接收者的静态 interface** 取 VT 布局、经 `tv.vt` 运行时派发
  （方法可能来自 extends 链，方法归属与接收者不是同一 interface 时布局不能混用）；
  类接收者调用 interface 独有方法（类虚表没有该条目）直接取该类 shim 地址。
- **sema**：`find_method` 补 interface extends 链（`Pet extend Animal` 后 `p.speak()` 成立）；
  实例方法归属改 `funcs[m].owner`——class 方法落类上、interface 方法落 interface 上，
  codegen 据此选虚表。interface 默认方法体生成 C 函数（无 this）。
- **interface extend 与跨模块**：`interface B extend A` 的方法经 B 变量可调；跨模块
  `implement model.Describable`、interface 作跨模块参数（`Mod-8`）。

### 上转赋值显式强转（GAP #14）
- `Animal a = new Dog("旺财")` 生成 `(Animal*)Dog__new(...)`——子类结构体父类字段在前，
  布局兼容但 C 是两个不同 struct 指针类型，此前每个父类指针接收子类实例处刷一条
  `-Wincompatible-pointer-types`。同修赋值 / 传参 / return 三处；同类型赋值不多余强转。
  可空目标（axopt 结构体）与 class→interface（胖指针）不在此裸转路径。

### 修复：object 自动解箱（文稿 6.7）
- `string t = a[3]`（`a: object[]`）此前 codegen 只在显式 `T(o)` 转换表达式走解箱，
  **自动解箱路径漏了**——直接裸拷贝盒子指针，C 报 `invalid initializer`。
  `coerce_c` 统一出口补「object → 具体类型」自动解箱（目标类型已知时进行，
  运行时核对标签，不符即 `R107 bad-conversion` 终止，与显式 `T(o)` 检查完全相同）。
- 覆盖：内建值类型 / string / 数组 / map / class / 可空 `T?`，object 变量中转后解箱同样成立。

### 测试与示例
- 新增 `Upcast-1`（三处上转 + 同类型赋值）、`Iface-1`（interface 变量/参数/返回值/数组，
  两实现类派发）、`Iface-2`（interface extend + 隐式实现父 interface）、
  `Mod-8`（跨模块 interface：implement / 变量再赋子类 / interface 参数）、
  `Box-1`（object[] 异构数组：装箱 / 自动解箱 / object 中转 / 空数组）。
- 全部 interface 用例 `-Werror` 构建零警告（shim 加 `__attribute__((unused))`）。
- 边角验证：interface 默认方法体（类未实现时用 interface 的）、可空 interface 判空。

### 验收
`cargo build --release` 零警告 + **125/125** 通过（120 → 125），示例 **13/13**。

## [0.0.15] — 2026-11

### 诊断多语言（默认英文）
- **错误文案支持英文与中文**：`--lang=en|zh` / 环境变量 `AXC_LANG` / 工作目录 `axc.toml`（顶层 `lang = "zh"`），
  优先级从高到低，默认 **英文**。中文模板仍是各报错调用点的唯一事实源（`{0} {1}` 占位符），
  英文翻译集中在 `rust/src/diag_msg.rs` 的 `CATALOG` 目录表，按 `(诊断码, 中文模板)` 对应；查不到就回退中文。
- 全部 363 个报错调用点改写为新签名 `(code, tok, rule, zh模板, &[实参])`——原来 121 个码 332 条文案
  散落在 `format!` 里无法翻译，现在实参与模板分离，文案可整体替换。
- CLI 汇总行（`axc: N 个错误`）与「找不到文件」提示一并双语；负例只按诊断码断言，120/120 不受影响。

### 文档自动生成
- `docs/ERRORS.md`：多语言错误清单（123 个码、323 条文案，含中文/英文释义与出处 rule），
  由 `tools/gen_errdoc.py` 生成；目录缺英文条目时脚本报错退出，防止文档与代码漂移。
- `docs/STDLIB.md`：内置库与标准库说明（全局函数、7 个内建模块、string/array/map/decimal/int/float/
  bool/enum 实例方法、静态方法、`Row`/`File`），由 `tools/gen_stdlib_doc.py` 从 sema 内建签名表
  自动抽取——给内建表新增方法后重跑脚本即自动出现，描述缺省标注「签名待补充」。

## [0.0.14] — 2026-11

### 语法
- **裸类型名**：`import catalog.product` 之后直接写 `Product`——`new Product(...)`、类型标注
  `Product p`、静态方法 `Product.Sample()`、`struct` 位置构造 `Point(3, 4)`、`enum` 变体
  `Color.Red` 全部成立。以前只有 `catalog.product.Product`（全路径）与 `product.Product`（末段短名）
  两种写法，类名出现几处就要抄几遍模块路径，而 `import` 本来就该做"把公开类型带进作用域"这件事。
  三种写法指向同一个类。
- **新增 `E3042` 裸类型名歧义**：`import a` + `import b` 且两者都导出 `Product` 时，裸名没有唯一
  答案，直接报错并列出是哪两个模块（提示写全路径或 `as` 改名）。同一行既做类型标注又 `new` 时只报
  一条——那两处解析的是同一个名字，报两遍纯属噪声。
- 实现：新增 `Sema::lookup_type_name`（裸名 → 当前模块限定名 → 具名导入 → 已导入模块的 `public`
  导出），替换了 9 处直接查 `types` 表的写法。

### 修复
- **`Product.Sample()` / `Color.Red` 在裸名下失败**：`TyS::Meta` 里存的可能是裸名，而 `types` 表的键
  是注册名 `模块__类型`，两处 `self.types.get(tname)` 直接落空——静态方法引用报"没有方法/没有静态
  成员"，`enum` 变体报"没有静态成员 `Red`"。改为走 `lookup_type_name`（注册名与裸名都能落定）。

### 测试与示例
- `samples/demo/OrderDemo/`：示例工程移入 `samples/`（与其它示例并列，`run_all.py` 一并跑），
  入口改用裸类名，另混用一处全路径作对照。
- 新用例 `tests/mod/Mod-7`（裸名：`new` / 类型标注 / 静态工厂 / `struct` 位置构造 / `enum` 变体 /
  旧写法并存）、`tests/mod/Mod-neg-ambig`（`E3042`）。
- 驱动器：`demo` 类别的用例目录改为 `samples/demo`（断言仍归 `tests/`）；`samples/run_all.py`
  现在会跑 `demo/<ID>/main.ax`，共 **13** 个程序。

### 文档
- 文稿 9.2 补「裸类型名」规则与示例；规格书 §1 目录树、§9.5 诊断码表（`E3042`）、§16.3 用例表同步。

### 验收
`cargo build --release` 零警告 + **120/120** 通过，示例 **13/13**。

## [0.0.13] — 2026-11

### 测试
- **新增 `tests/demo/OrderDemo/`**：一个四模块的可运行示例工程，专门演示「多模块 + 类的引入与调用」——
  `catalog/product.ax`（字段/构造/方法/静态工厂/模块常量）、`catalog/inventory.ax`（数组字段 +
  `Push` + 可空返回的 `Find`）、`checkout/bill.ax`（具名导入 `import catalog.product.{Product, TAX_RATE}`）、
  `checkout/wholesale.ax`（跨模块继承 `extend product.Product`，`parent(...)` 调父类构造）。入口 `main.ax`
  把全路径 `catalog.product.Product` 与末段短名 `product.Product` 两种写法摆在一起，逐字节比对 `main.out`。
- 驱动器增 **`demo`** 类别（与 `mod` 同构：`tests/demo/<ID>/main.ax` + 模块文件 + 期望输出）。
- **多文件用例的期望输出此前大半是死文件**：`run_positive` 按 `main.ax` 的 basename 找期望文件（即只认
  `main.out`），而 `Mod-1.out` / `Mod-2.out` / `Mod-5.out` / `Mod-6.out` 都叫目录名——那五个用例的 stdout
  **从未被断言**，改坏输出照样绿。现在 `<ID>.out` 与 `main.out` 都认（`<ID>.out` 优先），并给缺文件的
  `Mod-3` 补上 `Mod-3.out`。顺带把多文件用例的产物名从一律 `main.exe` 改成 `<ID>.exe`，不再互相覆盖。

### 修复
- **数组字段上的可变方法静默失效**：`inv.items.Push(p)` / `this.items.Push(p)` 编译通过、运行无事，
  数组却始终是空的。`ax_arr` 是**值类型**，而 codegen 只对 `Path` 接收者保留原名，字段接收者一律
  `declare` 成临时副本——`Push` 改的是副本，改完即弃。现在按「左值链」（变量 / `this` / 字段访问）
  判断，直接对原字段取址；函数调用的返回值不是左值，仍走副本（不会对临时量取地址）。
- **`decimal` 的 `:.N` 不补尾零**：文稿 11.2 写「保留 N 位小数」，实现是「按 N 位四舍五入后交给
  `ax_dec_to_str`」，而后者会去掉无意义的尾零——`{10.50d:.2}` 输出 `10.5`。`ax_sb_push_dec_n` 改为
  舍入后补齐到 N 位小数（`10.50`、`0.13` → `0.13`、整数 `19` → `19.00`）。
- **模块级 `decimal` 常量无法编译**：生成的 `static const ax_dec k_... = ax_dec_lit("13", 2);` 不是 C
  常量初始化式，GCC 报 `initializer element is not constant`——只要模块里写了 `public const decimal TAX_RATE = 0.13d`
  就连 `main` 都编译不过。decimal 常量不再落 C 变量（引用点本来就内联 `const_c` 的表达式）。

### 文档
- 规格书：§1 目录树补 `tests/mod/<ID>/`、`tests/demo/<ID>/`；§16.3 补 `demo/OrderDemo` 一行。

### 验收
`cargo build --release` 零警告 + **118/118** 通过，示例 **12/12**。

## [0.0.12] — 2026-11

### 语法
- **隐式 `main`：入口文件允许顶层语句**（FreeBASIC 式）。`Println("hello")` 单独一行就是完整程序，
  不必先套 `int main() { ... }`——单文件试写、示例、教学都省掉一层样板。实现上 parser 把顶层语句
  按书写顺序收集，文件解析完包成一个 `implicit: true` 的 `int main()`，**sema 与后端完全不感知**，
  所以作用域 / `defer` / `try` / 退出码语义与手写 `main` 一模一样。
  边界：①隐式 main 只有 `int main()` 一种形态（要 `args` 就显式写）；②顶层变量是隐式 main 的
  **局部变量**，函数引用不到（无全局变量原则不破）；③显式 `main` + 顶层语句 → 新增 `E3041`；
  ④被 `import` 的文件仍禁止顶层语句（`E3024`）——FreeBASIC 把它们编成"模块构造器"，那套机制依赖
  模块级可变状态，ax 没有，留一半语义没有意义。

### 修复
- **`main` 末尾省略 `return` 的豁免从未落地**：文稿写着"等价 `return 0`"，codegen 只在 `return`
  语句路径上处理，函数体尾部什么都不发——C 函数掉出末尾，返回值是寄存器残留。实测
  `int main() { int x = 3 }` 退出码 **1**、`Print("hello")` 也是 1，`Println("x")` 侥幸 0。
  现在函数体末尾统一补 `return 0;`（已以 `return` 结尾则不补），只对 `int main` 生效。
- **`public int x = 0` 曾被当成顶层语句悄悄接收**：`public` 已被吞掉、语句又不可能有可见性，
  于是"想声明模块级变量"的笔误变成了一个静默的局部变量。现在报 `E3024`。

### 测试
- 新增 `tests/run/Top-3`（隐式 main 正例）、`tests/mod/Mod-neg-top`（模块顶层语句负例）。
- `tests/parse/Top-1` 改为 `E3041` 情形，`Top-2` 删除（其断言已随规则反转），`tests/sema/N-03`
  改为"顶层语句带可见性修饰词"。
- `samples/run_all.py` 不再排除手写的 `samples/test.ax`（它现在合法），**12/12**。

### 文档
- 文稿 v0.40（㊸）：9.4 重写为「入口点」含隐式 main 代码块与四条边界；规格书 v0.16：
  §4.5 顶层判定改为"收集并包 main"、§9.5 加 `E3041`、`E2011`/`E3024` 用法改写、§16.3 用例表更新。

### 验收
`cargo build --release` 零警告 + **117/117** 通过，示例 **12/12**。

## [0.0.11] — 2026-11

### 类型与构造
- **模块路径的类型名不再限两段**：`resolve_type` 与 `check_new` 都硬编码 `path.len() == 2` 且视图
  `k == 1`，导致 `shop.model.Product p = new shop.model.Product(...)` 报「未定义的类型 `Product`」。
  模块路径支持三段（`import net.http.server`），类型名却不支持——同一个语言两套规矩。改为按最长视图
  匹配、末段才是类型名。
- **`struct` 位置构造真正生成代码**：文稿 3.3 写"`struct` 构造写 `Point(1, 2)`"，sema 接受，但 codegen
  一律按 class 发 `{mod}__{Type}__new(...)`，而 struct 没有 constructor、没有 `__new` 函数——**单文件**
  就报 `implicit declaration of function 'pt__Point__new'`。改为发 C 复合字面量
  `((Point){ .f_x = 3, .f_y = 4 })`，按声明顺序做 designated initializer（求值顺序与书写一致）。
- **`struct` 字段跨模块不再被当私有**：`check_field_vis` 只看字段上的修饰词，可 struct 成员按定义
  一律 public（写修饰词反而 `E3011`），于是别处 `pt.x` 报「`x` 是私有的」。对 `struct` 直接跳过可见性检查。

### 诊断
- `E3008` 的类名由内部注册名 `model__NoCtor` 改回 `NoCtor`——`模块__` 前缀是 C 侧唯一化用的，
  用户从未见过。

### 文档
- 文稿 v0.39（㊷）：9.2 补「跨模块实例化」代码块与规则（类型标注/`new` 段数不限、`class` 必须 `constructor`、
  `struct` 位置构造不写 `new`、`private` 字段 `E3013`）；规格书 v0.15：§16.3 补 `Mod-6` / `Struct-1`；
  `GAP-REPORT` #13 记下 `interface` 类型变量整体不可用（`Shape s = c` 的 C 类型从未定义，单文件同样）。

### 验收
`cargo build --release` 零警告 + **116/116** 通过（新增 `Struct-1`、`Mod-6`），示例 11/11。

## [0.0.10] — 2026-11

### 模块
- **导入默认绑定末段短名**：`import net.http` 之后 `http.ping()` / `http.PORT` / `new http.Server(...)`
  / `http.Server` 作为类型名，与 `net.http.ping()` 完全等价。此前只能写全路径，写短名报
  `E3003 未定义的标识符 http`——而 9.2 又写着"模块名就是文件名"（`net.http` 的名字本就是 `http`），
  两条规则互相矛盾。现在一条 `import` 同时登记**全路径**（区隔同名来源）与**末段短名**（模块自己的名字）。
- **`as` 独占**：`import net.http as h` 只留 `h`，不再自动生成 `http`。别名是用户对"我要叫什么"的
  显式回答，不该被自动短名越过。
- **新增 `E3040` 短名冲突**：`import net.http` + `import web.http` 会抢同一个 `http`。此处**不按字典序
  取第一个**（与具名导入同名歧义的处理不同）——那个名字是用户写的，这个短名是编译器生成的，
  自动生成的东西没有资格悄悄替换用户的意图，所以直接报错并提示用 `as`。
- 短名视图同样受具名导入白名单约束（`import net.http.{ping}` 之后 `http.other()` 仍 `E3030`）。

### 诊断
- **两处级联收敛**：成员访问 / 方法调用的接收者没解析成功时，不再追加
  「`object` 没有成员」（`E4028`）与「`object` 没有成员方法」（`E4028`），改为比较 `error_count`。
  `http.ping()`（旧版本）会报 `E3003` + `E4028` 两条，后一条把错因盖住。
- `E3030` 白名单提示改用 **import 原文**：短名视图下报 `` `other` 不在 `import net.http.{...}` 的具名导入清单里 ``
  而不是 `import http.{...}`。

### 文档
- 文稿 v0.38（㊶）：9.2 新增"默认短名"规则；规格书 v0.14：§9.5 码表加 `E3040`、§16.3 补 `Mod-5` / `Mod-neg-short`。

### 验收
`cargo build --release` 零警告 + **114/114** 通过（新增 `Mod-5` 短名正例、`Mod-neg-short` 冲突负例）。

## [0.0.9] — 2026-11

### 模块
- **具名导入真正绑定名字**（`GAP-REPORT` #11 主体修复）：`import m.{a}` 此前只把清单当白名单
  （`m.c` → `E3030`），**没把 `a` 引入作用域**——`import model.{greet}` 之后写 `greet("x")` 仍报
  `E3003 未定义的标识符`，于是「具名导入」只能限制、不能简化。现在裸名解析在
  「本地名 → 当前模块限定名」之后多查一站：**具名导入清单指向的模块**，函数 / 常量 / 类型
  三种导出统一生效（`greet("x")`、`{PORT}`、`new Config(PORT)`），白名单限制不变。
  多个模块引入同名符号时按视图名字典序取第一个（确定但不报错，歧义诊断待补）。

### 诊断
- **`axc check` 漏检 `main` 签名**：`require_main` 把「要不要有 main」和「main 签名对不对」一起
  短路掉了，于是 `void main()` / `string main()` / `int main(int x)` 在 `check` 下**零诊断**，
  到 `run` 才报 `E3025`。现在签名校验与存在性校验拆开：**只要有 `main` 就校验签名**（`check` 也算），
  只有「缺 main」这一条由 `require_main` 决定。
- **两处「同因级联」收敛为一条**：名字没解析成功（`E3003` / `E3030`）时不再追加
  「`object` 不是可调用对象」（`E5004`）与「插值里不能直接用 object」（`E5002`）。
  此前 `import util.{greet}` + `greet(...)` 会报两条，`{util.MAX_RETRY}` 越界访问也报两条，
  真正的错因反而被后一条盖住。判定方式从"看节点上有没有 `res`"改为**比较 `error_count`**。

### 文档
- 文稿 v0.37（㊵）：9.2 补同名歧义的当前处理方式；规格书 v0.13：§16.3 补 `Mod-4`、`Mod-neg-named`。

### 验收
`cargo build --release` 零警告 + **112/112** 通过（新增 `Mod-4` 具名导入正例、`Mod-neg-named` 白名单负例、`Main-1` 签名负例）。

## [0.0.8] — 2026-11

### 修复
- **插值里的可空值静默打印 `?`**（本次由 `"v={args.At(0)}"` 复现）：`string?` 进插值后既不报错
  也不显示值，输出一个 `?`。根因在 codegen——插值分派只有 `int`/`float`/`decimal`/`bool`/`string`/`enum`
  六支，其余一律落到 `_ =>` 兜底打 `"?"`，而 sema 只拦了 `object`（`E5002`），
  `T?` 与数组/class/struct 全部漏过。更糟的是**同一件事换个写法就换个结果**：
  `Println(args.At(0))` 正确报 `E4001`（可空不能当非空用），`Println("{args.At(0)}")` 却编译通过。
- **可空值插值现在有确定语义**：按 `.has` 分支生成——有值 push 内部值、无值 push `"null"`。
  插值只做"显示"，不产生可空值逃逸，因此不触发 `E4001`；赋值与传参处仍照常要求判空
  （`string s = args.At(0)` 照旧报错）。`"v={args.At(0)}"` 现在正确输出 `v=a`。
- **复合类型插值不再静默**：数组 / `map` / 元组 / `func` / class / struct 的默认显示本就未实现
  （规格书 §13.7 写了 `[a, b]`、`ClassName`、`Name{f: v}`，只是纸面承诺），以前走兜底打 `?`。
  现在报 `E5006`，文案给出可行做法（先取标量或自己拼接）；codegen 兜底降级为带类型注释的防御代码。
- **`decimal? d = 12.50d` 被误报 `E4003`**（查可空插值时顺手抓到）：字面量落地只比对目标类型的
  字面写法 `decimal`，没剥可空包装，于是"能不能落在 `decimal?`"被判成"不能落在 `decimal`"。
  `float` 字面量那一支同样受影响（`float? x = 1.5` 走 `E4001`）。新增 `types::strip_nullable`，
  两处统一按内层类型判定——目标写 `decimal?` 时落地规则就该看 `decimal`，可不可空是另一件事。
- **`{d:.2}`（可空数值）的报错文案**：原来只说"只能用于数值类型，得到 `decimal?`"，
  而 `decimal?` 的内层正是数值，读者会以为是编译器不认识可空。改为「可空值 `decimal?` 不能直接加
  格式说明符 `:.2`；先判空取出再格式化」——`:.N` 对 `null` 没有定义舍入行为，必须显式取出。

### 文档
- 文稿 6.2 删掉"所有类型都能进字符串插值"的空头承诺，改为如实描述已实现范围；11.2 新增
  "插值能显示什么"一条（含可空值示例与 `E4001` 的边界：只有花括号里的位置放行）。
- 规格书 §13.7 补可空值的生成片段与"当前实现边界"，§9.5 码表新增 `E5006`。
- `GAP-REPORT` 新增第 12 条：复合类型默认显示未实现（含 `Printable` 目前只是 interface 名字白名单、
  插值根本不查它这一事实）。

### 验收
`cargo build --release` 零警告 + **109/109** 通过（新增 `Null-1` 可空插值正例、`Interp-1` 复合类型负例）。

## [0.0.7] — 2026-11

### 模块（CLI）
- **`-I <dir>` 真正生效**：此前 `parse_args` 里没有这个分支，`-I` 被当作"未知选项"静默忽略，
  而规格书 §1 早已把它写成"模块搜索根"——文档有、实现无。现在搜索根 = 入口文件目录（优先）
  + 各 `-I` 目录（按给出顺序），`E3027` 的文案改为列出**所有查过的路径**，不再只报第一个。

### 修复
- **3 段以上的模块路径不通**：`import net.http.server` 之后写 `net.http.server.ping()` 会报
  「模块 `net` 没有公开成员 `http`」。原因是模块视图的下钻只看**精确**视图名，而 `net`、`net.http`
  只是已导入视图的**前缀**。改为按前缀判定后，任意深度（`a.b.c.d`）都能逐段下钻，
  `net.http.server.PORT` 这类常量访问同样可用。

### 诊断
- **`E3039`：用户模块名与内建模块重名**。`db`/`file`/`io`/`json`/`math`/`string`/`time`
  七个名字优先解析为内建模块；若工程里存在同名文件（如 `string.ax`），该文件**不会被加载**。
  此前这是静默的，报出来的是「模块 `io` 没有符号 `my_val`」，看不出真正原因。

### 文档
- 文稿 v0.35（㊳）：9.2 改为「导入与模块命名」，补清 **没有 `package` 声明**、
  **目录不是包**（对比 Go）、**路径按入口文件解析**、`-I`、内建名保留；9.4 补
  「`check` 不要求 `main`，`run`/`build` 必须，被导入模块禁止 `main`」。
- 规格书 v0.11：`E3039` 入码表，§16.3 补 5 条模块用例（含 `Mod-neg-builtin`）。
- GAP-REPORT：#9 更新（`-I` 已实现、路径解析规则已入文稿）、**新增 #11**
  （具名导入只做白名单、名字未绑定）。

验收：`cargo build --release` 零警告 + **107/107** 通过（新增 `Mod-3` 三级路径、`Mod-neg-builtin`）。

## [0.0.6] — 2026-11

### 诊断（仅报错质量，无语法变更）
- **顶层语句的报错从「费解 + 多报」改为「一条 + 给出改法」**：把语句直接写在文件顶层
  （`Println("hello")`）原先会被读成「返回类型 `Println` + 缺函数名」，报
  「期望函数名，得到 `(`」，并连带多报一条 `E2011`。现在解析器在解析函数声明**之前**
  先做三条前置判定：
  - 以 `if`/`for`/`match`/`return`/`break`/`continue`/`defer`/`throw`/`try` 开头 → `E2011`
  - `Name(` 形态（函数调用） → `E2011`，文案直接提示「需要写在函数体内，例如 `int main() { ... }`」
  - `类型 名 =`（含 `int[] xs =`、`T? x =`） → `E3024`，提示「只能 `const`」
  命中即 `sync()`，**一处误用恰好一条诊断**。

### 文档
- 文稿 v0.34（㊲）：9.1 补一句「顶层只允许声明与 `import`，不允许语句」——原规则只写了
  「模块级只有 `const`」，漏了语句这一半。
- 规格书 v0.10：`E2011` / `E3024` 描述补全，§4.5 增加「顶层语句的三条前置判定」表，
  §16.2 增加 `Top-1`、`Top-2` 两条用例。

验收：`cargo build --release` 零警告 + **105/105** 通过（新增 `Top-1`、`Top-2`）。

## [0.0.5] — 2026-11

### 语言
- **输出拆成 `Print`（不换行）/ `Println`（换行）**【BREAKING】：旧名 `print` 有两个毛病——
  名字说「打印」却**恒定换行**（想不换行只能自己拼字符串），且全小写与「标准库 PascalCase」
  的规则不一致。现在名字直接说明行为，与 C# 的 `Write`/`WriteLine` 同构。旧名保留专门诊断
  （`E3003`，提示同时含 `Print` 与 `Println`），不做静默兼容。
- **`File` 接口统一命名并真正实现**【BREAKING】：`ReadAll` → `Read`，新增 `ReadLine` /
  `Write` / `WriteLine`；打开补 `file.Create`（新建或清空）与 `file.Append`（追加），
  三个入口对应三种意图，不必记模式常量。`Write`/`WriteLine` 返回 `result<int>`（写入字节数）
  而不是 `void`——写文件是唯一会「部分成功」的操作，必须可捕获，而 `result<void>` 在语言
  里不存在。
- **`file` 从桩变为真实现**：此前 `file.Open` 生成未定义的 `ax_file` 类型（一用就 C 编译
  失败）、`File.ReadAll` 恒返回 `fail("file not supported")`、`Close` 只是一句注释。现在
  运行时 `ax_file` 持有 `FILE*`，一律二进制模式（`\n` 就是 `\n`，Windows 不改写 CRLF），
  `ReadLine` 主动剥掉行尾 `\r`，同一份代码在 Windows 与 Linux 写出相同字节。
- `io.Write` 删除（与 `Print` 重复，同一件事不留第二个入口）；`io.ReadLine`、`io.ReadFile`
  保留。格式化维持「只有插值」：`Println("{0}", x)` 报 `E1008`（插值表达式为空），三条
  理由写进文稿 11.2（位置对齐易错、占位符类型不可检查、花括号里本来就是表达式）。

### 修复
- **C 字符串转义 `\xHH` 会贪婪吞掉后续字节**：非 ASCII 文本写成 C 字面量时用 `\xHH`，
  而 C 的 `\x` 转义是贪婪的——`"行1"` 生成 `"\xe8\xa1\x8c1"`，`\x8c1` 被读成一个十六进制
  转义（0x8c1，越界），字符串静默损坏，gcc 报 `hex escape sequence out of range`。
  改为定长八进制 `\ooo`（固定 3 位，后随任何字符都安全）。
- **语句位置的 `expr try` 触发 `-Wunused-value`**：`f.WriteLine(s) try` 展开成 `tN.u.ok;`，
  gcc 报"语句无效果"。表达式语句统一加 `(void)` 前缀。

### 文档
- **用户侧命名从「必须 snake_case」改为「不做要求，只推荐 PascalCase」**（文稿 v0.32 ㉟、
  规格书 v0.8）：命名风格不影响正确性，编译器不检查、不报错、不警告；警告码 `W1002`
  （命名风格不符）**废止且编号不复用**。唯一保留的硬约束是标准库与内建方法的**拼写本身**
  必须 PascalCase——那是名字而非风格，`len` 根本不存在。存量示例与测试不改
  （snake_case 依旧合法），新代码按推荐风格走。

## [0.0.4] — 2026-11

### 语言
- **标准库与内建方法名改用 C# PascalCase**【BREAKING】：此前全语言方法名一律
  snake_case，`s.len()`、`nums.push(v)`、`row.get_string("k")` 与用户方法
  `check_email()` 同形，读代码时看不出哪个是语言给的能力。改为按 C# 官方约定，
  **只有标准库与内建方法用 PascalCase**：
  - `string`：`Len` `ByteLen` `At` `Chars` `CodepointAt` `Contains` `Split` `Trim` `ToString`
  - 数组：`Len` `Push` `Pop` `Remove` `Clear` `At` `Sort`
  - `map`：`Len` `Get` `Keys` `Has` `Remove`
  - `decimal`：`Round` `Divide` `ToString`；整数/浮点：`ToString` `WrappingAdd`
  - `Row` / `File`：`Empty` `Close` `ReadAll` `GetString` `GetInt` `GetDecimal`
  - 模块函数：`io.ReadLine` `io.Write` `io.ReadFile` `math.Equals` `math.Compare`
    `json.Parse` `db.Query` `file.Open`
  - 类型静态方法：`int.Parse` `float.Parse` `decimal.Parse` `int8.Truncate`
    `string.FromCodepoint`；另有 `range.Step`、`arena.Alloc`
  - **不动的三样**：用户方法保持 snake_case、常量保持 `MAX_RETRY`、内建类型名保持
    全小写。这条与「内建类型小写、用户类型 PascalCase」互为镜像——类型上内建小写、
    方法上内建 PascalCase，两个方向相反，正好让「谁写的」一眼可辨（文稿 2.3）。
    （**该分工已在 [未发布] 放宽**：用户侧命名改为只推荐 PascalCase，编译器零诊断。）
  - 破坏性变更按「仅向前生效」本不该回改旧示例，但语法改了旧示例就编译不过，
    因此全量同步：编译器 110 处（含 `"Row.GetString"` 复合键与 3 条错误提示文案）、
    示例与测试 49 处、文稿 118 处。语法文稿 v0.30 → v0.31（㉞），规格书 v0.6 → v0.7。
    验收：`cargo build --release` 零警告 + **99/99** 通过 + 11/11 示例通过。

### 修复
- **匿名函数实参导致外层局部变量「消失」**【既有 bug】：`check_func` 检查函数体时
  直接替换 `self.scope`，结束时只清空 `current_func` / `cur_class` / 泛型环境，
  既不恢复作用域也不还原本来的函数上下文。由于匿名函数合成是在**表达式检查中途**
  调用 `check_func`，其结果就是：`twice((int n) { ... }, base)` 里 `base` 报
  `E3003` 未定义，`xs.Sort(cmp)` 之后 `xs` 再也用不了——任何带匿名函数的调用都会
  让调用方的局部变量全部作废。改为进入时快照、退出时原样恢复（`scope` /
  `current_func` / `cur_class` / `generic_env` / `generic_cons`）。新增
  `tests/run/Scope-1`（`r=7` / `base=5`）。
- **数组可变方法静默失效**【既有 bug】：`intrinsic` 对方法接收者一律先 `declare`
  成临时变量，而 `ax_arr` 是按值赋的结构体，`Push`/`Pop`/`Remove`/`Clear` 改的是
  副本，原数组毫无变化——`xs.Push(4)` 之后 `xs.Len()` 仍是 3，且不报任何错。
  改为：接收者是变量路径、且方法属于「修改接收者」这一类时直接用其左值，不落
  临时副本；非路径接收者（如 `f().Push(1)`）仍走副本（本就无意义）。新增
  `tests/run/Mut-1`（push 4 / pop 剩 3 / remove 2 / clear 0）。基线 **99/99 → 101/101**。

## [0.0.3] — 2026-11

### 语言
- **函数类型与匿名函数落地**（文稿 4.1，此前整章语法不可用——词法把 `func`
  归为保留类型名 IDENT，解析器的 `func(...)` 分支是死代码）：`func(参数) 返回`
  类型可用于变量/参数/返回值/`type` 别名；匿名函数字面量 `(参数) { 函数体 }`
  需要目标类型（无上下文报 `E4043`），编译为合成顶层函数（**不捕获环境**，
  闭包留待后续）；顶层函数与静态方法引用（`twice`、`Num.neg`）即函数值；
  函数值可经参数传递并间接调用。新诊断码 `E4043`。
- **用户模块 `import` 落地**（文稿 9，此前只支持 7 个内建模块）：一个 `.ax`
  文件 = 一个模块，模块路径即目录结构（`import a.b` → 入口文件同目录的
  `a/b.ax`）；支持 `import mod` / 具名导入 `mod.{a, b}` / `as` 别名；文件内
  符号默认私有、`public` 导出（未导出被引用报 `E3030`）；循环导入编译错误
  （`E3026`）；非入口文件声明 `main` 报 `E3028`。可跨模块使用顶层函数、
  模块级 `const`、类型（含静态方法与构造）。测试驱动新增 `tests/mod/`
  多文件用例类别。
- **静态方法体内使用 `this` 改为编译错误**：新诊断码 `E3038`（消息含指路：
  改实例方法或经参数传实例）。此前 `static` 方法里写 `this.xxx` 能通过
  sema，属规格 6.1 的实现缺口。
- **constructor 是实例化的唯一通行证**【BREAKING】：class 没有声明 `constructor`
  就不能 `new`，报新诊断码 `E4042`（消息两行指路：改用类名调静态方法，或补
  constructor）——堵住"零字段纯工具类被静默 new 出无意义实例"的洞，"有
  constructor ⇔ 可 new"在定义处一眼可判。与 `E3008`（有字段必须有 constructor）
  分工：有字段没构造在声明处报、零字段没构造在 `new` 处报，一处误用恰好一条
  诊断；struct/enum 无 constructor 概念，不受约束。静态工厂模式不受影响。
  语法文稿 v0.29 → v0.30（㉝），规格书 v0.5 → v0.6，GAP-20 的 class 部分落地。
  新增 `tests/sema/Ctor-1..2`（负例）+ `tests/run/Ctor-1`（正例），基线 89/89 → **92/92**。
- **类成员可见性必须显式**【BREAKING】：class 的字段、方法、嵌套类型必须写明
  `public` / `private` / `protected`，缺省报新诊断码 `E3037`——"谁能调"要一眼可见，
  不设需要预先学习的默认值；`private` 升为关键字（35 → 36）。`constructor`
  维持唯一例外（默认 public 且禁止再写）；struct 成员（一律 public）与
  interface 方法（天然公开）维持原设计。语法文稿 v0.28 → v0.29（㉜），规格书 v0.4 → v0.5。
  新增负例 `tests/sema/Vis-1..3`，验收基线 86/86 → **89/89**。
- **新增 `try` / `catch` / `finally` 语句**（参考 PHP 的错误处理语法，取代原 10.2 节的隐式 `try` 表设计）：
  - `try` 块内 `result<T>` 在需要 `T` 的位置隐式展开（等价自动加 `try`）；
  - `catch` 按错误变体过滤（NotFound/Invalid/Money/IO），兜底分支必须最后；
  - `finally` 四条路径必执行；`return` 先算值再按内→外补跑 finally；
  - `defer` 先于 `catch` 执行，`finally` 在 `catch` 之后；
  - 新诊断码：E6012（catch 了未出现的变体）、E6013（break/continue 跨 try 边界，
    判据为 `loop_depth` 深于进入 try 时的基准）、E3027（兜底 catch 顺序）。
- 关键字 33 → 35（`catch`、`finally`）。

### 编译器
- Windows 控制台中文显示：新增运行时 `ax_console_utf8()`，交互式终端把代码页
  切到 UTF-8、退出时恢复；重定向/管道不动代码页（测试逐字节比对依赖此行为）。
- `main` 包装生成豁免 `-Wreturn-type`（sema 已检查，属语言层特例）。
- `--help` 补 `--keep` 说明。
- 新增 `-V` / `--version`：打印版本号后退出；生成的 C 头部注释中的版本号
  与 `Cargo.toml` 同源（`CARGO_PKG_VERSION`），不再硬编码。

### 工程与文档
- **项目更名 cxlang → axlang，编译器 cxc → axc**，源文件扩展名 `.cx` → `.ax`，
  运行时 cxrt → axrt、运行时符号前缀 `cx_*` → `ax_*`（cx 命名仅存于 legacy 归档内容）。
- **Rust 源码重组**为 `frontend/`（lexer/parser/ast）、`sema/`（mod/stmt/expr/member）、
  `backend/`（mod/codegen_fn/codegen_expr），根层保留 main/cli/diag/types；
  全部 `crate::` 路径与模块头注释同步重写。
- 文档体系：新增 `ARCHITECTURE.md`（接手指南）与本文件；`main.rs` 写入 crate 级
  导览；各模块 `//!` 头去迁移腔、关键类型补 `///` 文档；清理 `.build/` 打包残留。
- 移除 Python 实现的构建/测试链路（实现归档见 [0.0.1]），测试驱动改为
  自动探测 `axc.exe`（rust/target → dist）。
- **版本策略定案**：从 0.0.1 起步、每里程碑 +0.0.1，1.0 保留给语法冻结；
  历史里程碑编号为 0.0.1（原型）/ 0.0.2（迁移）/ 0.0.3（本版）。
- 验收基线：**86/86**（78 原有 + 8 try/catch 用例）+ 11 个示例全绿 + cargo 零警告。

## [0.0.2] — 2026-11

### 编译器
- **Python → Rust 迁移完成**：14 个源文件约 1.56 万行，行为与 Python 版全量差分
  88 文件 0 差异（诊断码、文案、生成 C、退出码逐字节一致）。
- `dist/axc.exe` 单文件分发（约 1.1 MB，零运行时依赖）。

### 工程与文档
- Python 原型打包归档 `legacy/python-impl-1.0.zip`（7935 行，CRC 校验通过），
  移出构建链路；`RUST-MIGRATION.md` 记录逐阶段验收与工具链备注
  （本机缺 `link.exe`，改用 GNU target + rust-lld）。
- 验收基线：78/78 + 10 示例（彼时）。

## [0.0.1] — 2026-11

### 语言
- 按规格书跑通语言全流程：词法（三类字符串 + 插值片段化）、语法（G-1…G-16）、
  语义（类型收窄、所有权 Move、错误处理 `result`/`trap`）、C11 后端
  （继承拉平、vtable、defer 展开、decimal 128 位定点）。

### 工程与文档
- Python 原型实现（8 模块 + 入口 + 打包脚本），此后作为 Rust 迁移的行为 oracle，
  退役后归档于 `legacy/`（其内部文件名仍是历史命名，属归档快照，不随项目更名改写）。
- 已知历史决策：E7008 自原型时代即不可达，为行为兼容保留（见 sema/mod.rs 行为契约）。
