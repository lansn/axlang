/* axrt.h -- axlang 运行时（规格书 §14）
 * 纯标准 C11，不使用任何 GNU/Clang 扩展（无 __int128、无 __builtin_*）。
 * 无运行时垃圾回收（No Runtime GC）：内存由程序显式分配/释放（malloc/free、arena、defer），
 * 运行时不包含任何 GC 线程、引用计数或自动内存回收机制。
 */
#ifndef AXRT_H
#define AXRT_H

/* A3 函数属性发射宏：codegen 产出的 C 代码经此守卫使用 GNU 属性。
 * 本头文件本体与运行时实现仍是纯标准 C11——AX_ATTR 只出现在 axc
 * 生成的 C 源码中，gcc/clang 下展开为 __attribute__(...) 生效，
 * 严格 C11 编译器下展开为空（属性降级但代码可编译）。定义
 * AX_NO_GNU_ATTR 可强制禁用（如用非 gcc 系编译器验证产物）。 */
#if defined(__GNUC__) && !defined(AX_NO_GNU_ATTR)
#define AX_ATTR(x) __attribute__(x)
#else
#define AX_ATTR(x)
#endif

/* hosted POSIX（Linux 原生与交叉）：-std=c11 进入严格 ANSI 模式后，glibc
 * 默认不暴露 POSIX 2008 接口（pthread_rwlock_t、utimes 等）。统一在此声明
 * 特性宏——必须位于任何系统头之前。Windows（mingw 无效应）与裸机
 * （AX_FREESTANDING，无 libc）不受影响。 */
#if !defined(_WIN32) && !defined(AX_FREESTANDING) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
/* realpath/getpagesize/usleep 等 BSD/杂项接口需要 _DEFAULT_SOURCE
 * （glibc 2.44 实测：仅 _POSIX_C_SOURCE 不暴露 realpath）。 */
#define _DEFAULT_SOURCE
#endif

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <string.h>
#include <stdlib.h>
#include <stdio.h>
#include <math.h>
#include <stdatomic.h>   /* C11 原子：atomic_load/atomic_store/atomic_compare_exchange_strong */

#if defined(AX_FREESTANDING)
/* newlib 的 stderr 宏展开引用 _impure_ptr（reent 结构），-nostdlib 下无法解析。
 * 裸机桩 fprintf 忽略 FILE* 参数，统一传 NULL 即可。 */
#undef stderr
#define stderr ((FILE*)0)
#endif

/* ax 标准库 math 模块中，为避免与 ax 层公开函数同名（E3018），extern "C" 块中
 * 将 C 标准库函数声明为 c_* 前缀；此处通过宏映射回 C 标准库真实名，使链接正常。 */
#define c_sqrt sqrt
#define c_pow pow
#define c_exp exp
#define c_log log
#define c_sin sin
#define c_cos cos
#define c_tan tan
#define c_ceil ceil
#define c_floor floor
#define c_round round
#define c_exp2 exp2
#define c_log2 log2
#define c_log10 log10
#define c_log1p log1p
#define c_sinh sinh
#define c_cosh cosh
#define c_tanh tanh
#define c_asin asin
#define c_acos acos
#define c_atan atan
#define c_atan2 atan2
#define c_hypot hypot
#define c_cbrt cbrt
#define c_trunc trunc
#include <inttypes.h>    /* PRId64 等格式化宏 */
#if defined(AX_FREESTANDING) && !defined(PRId64)
/* 裸机：-ffreestanding 下 gcc 内建 stdint.h 不标记 __int64_t_defined，
 * newlib 的 inttypes.h 会跳过 64 位格式宏——按 AAPCS 的 long long ABI 兜底 */
#define PRId64 "lld"
#define PRIi64 "lli"
#define PRIu64 "llu"
#define PRIx64 "llx"
#define PRIX64 "llX"
#endif
#include <time.h>        /* 时间函数 */
#include <errno.h>       /* errno */
#include <sys/stat.h>    /* stat/_stat, S_ISDIR/S_ISREG/_S_IFDIR/_S_IFREG */

#ifdef _WIN32
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0600
#endif
#include <windows.h>
#include <io.h>
#include <direct.h>
#include <process.h>   /* _environ */
#include <sys/utime.h> /* _utimbuf, _utime */
#elif defined(AX_FREESTANDING)
/* 裸机（GAP-ANALYSIS A1）：无 OS 头文件。线程/信号量/文件系统原语由
 * axrt_bm.c（静态堆 + 最小 C 库桩）与 AX_FREESTANDING 桩实现提供；
 * 依赖 pthread/unistd/windows 的运行时模块不参与裸机编译（编译驱动白名单）。 */
#else
#include <sys/time.h>
#include <pthread.h>
#include <semaphore.h> /* POSIX 计数信号量：Semaphore 句柄类型（P1-3） */
#include <unistd.h>    /* getpid/getppid/gethostname/environ */
#include <pwd.h>       /* getpwuid/getpwnam：os.user current/lookup 所需，标准 C11/POSIX */
#endif

#define AX_I64_HIGH_BIT ((uint64_t)1 << 63)


/* ---------------- arena（区域分配器，规格书 8.4 / O-17…O-20） ----------------
 * 整块同生共死：adopt 只登记指针（所有权移交区域），free 一次性释放
 * 区域内全部对象与 arena 自身。ArenaRef<T> 在 C 层就是 T*。
 */
typedef struct ax_arena ax_arena;
ax_arena* ax_arena_create(void);
ax_arena* ax_arena_adopt(ax_arena* ar, void* p);
ax_arena* ax_arena_alloc(ax_arena* ar, int64_t size);
void      ax_arena_free(ax_arena* ar);
/* per-container arena 原语声明在 ax_mentry/ax_map 定义之后（见下方 X-P1-1 深化段），
 * 此处不重复声明，避免前向引用未完成类型。 */

#ifdef __cplusplus
extern "C" {
#endif

/* ---------------- 崩溃（Rt-5） ---------------- */
#define R_INDEX   101
#define R_DIVZERO 102
#define R_INEXACT 103
#define R_OVERFLOW 104
#define R_SHIFT   105
#define R_FLOAT   106
#define R_CONVERT 107
#define R_PANIC   108
#define R_STACK_OVERFLOW 109
#define R_OOM     100
#define R_NULL_DEREF 110
#define R_USE_AFTER_FREE 111
#define R_DOUBLE_FREE 112
#define R_BORROW_ACTIVE 113

_Noreturn void ax_trap(int code, const char* file, int line, int col,
                      const char* fmt, ...);
_Noreturn void ax_oom(void);
void* ax_alloc(int64_t size);
void* ax_calloc(int64_t n, int64_t size);
void  ax_free(void* p);

/* ---------------- 运行期指针有效性检查（Rt-6） ----------------
 * ax_free 释放内存时，将已释放块登记到"死区表"。解引用/下标前调用
 * ax_ptr_check 检查指针是否落在任何已释放块范围内，若是则触发
 * R_USE_AFTER_FREE（111），防止使用已释放内存导致的未定义行为。
 * bump 池与 arena 上的指针不走 ax_free 单独释放，不登记死区；
 * 它们整体回收，访问已回收 arena 的指针属于逻辑错误，不在此检测范围。
 */
void ax_ptr_dead(void* p, int64_t size);   /* 释放时登记已释放块（size<0 表示未知，仅精确匹配） */
void  ax_ptr_check(const void* p, const char* file, int line, int col); /* 检查指针有效性 */

/* ---------------- 运行期 borrow tracking（Rt-6.6） ----------------
 * 在取地址 &x 时登记借用（ax_borrow_register），在 free(x) 前检查
 * 该内存是否仍有活跃借用（ax_borrow_check），若有则触发 R_BORROW_ACTIVE（113）。
 * 这与编译期 borrow checker（E7004/E7014/E7015）互补：编译期拦截可拦截的，
 * 运行期拦截编译期无法看穿的（如通过指针别名、跨函数传递等）。
 *
 * R_BORROW_ACTIVE（113）触发条件：
 *  1. free(x) 时，x 所指内存在 borrow table 中存在活跃借用（未被 release），
 *     即 free  while borrowed → R_BORROW_ACTIVE。
 *  2. borrow table 已满（达到 AX_MAX_BORROW_RECORDS，默认 256），
 *     无法登记新的取地址借用 → R_BORROW_ACTIVE。
 *     表满不再静默丢弃，避免 borrow 追踪失效导致的漏检。
 *
 * 语义：
 *  - ax_borrow_register(ptr, size, is_mut)：登记 ptr 指向的内存被借用，
 *    size 为被借用区域大小（<=0 表示未知，仅精确基址匹配），is_mut 为 1 表示独占借用。
 *    同一基址重复登记时，is_mut 取并发（独占优先）。
 *  - ax_borrow_release(ptr)：释放一个登记的借用（按基址精确匹配移除一条）。
 *  - ax_borrow_check(ptr)：检查 ptr 是否落在任一活跃借用范围内（按基址或范围匹配），
 *    若命中则 ax_trap(R_BORROW_ACTIVE)。
 *
 * 零开销：所有 borrow API 均为静态表线性扫描；未定义 AX_RUNTIME_BORROW 时，
 * 三个 API 为空内联，零运行时开销。
 */
/* 运行期 borrow tracking（Rt-6.6）：始终编译进运行时，生产构建也做运行期检测，
 * 与编译期 borrow checker（E7004/E7014/E7015）互补。若要彻底关闭运行期开销，
 * 可在 axc 编译驱动中不传 -DAX_RUNTIME_BORROW 且不调用 ax_borrow_* 的代码生成分支。
 */
#ifndef AX_MAX_BORROW_RECORDS
#define AX_MAX_BORROW_RECORDS 256
#endif
void ax_borrow_register(void* ptr, int64_t size, int is_mut);
void ax_borrow_release(void* ptr);
void ax_borrow_check(const void* ptr);

/* ---------------- AX_GUARD_MEM：分配器加固模式（Rt-6.5） ----------------
 * 定义 AX_GUARD_MEM 启用（调试构建，用户在编译 axc/rtc 时加 -DAX_GUARD_MEM）。
 * 生产构建不定义，ax_alloc/ax_calloc/ax_free 直接转发 malloc/free，零运行时开销。
 *
 * 三层防御：
 *  1. 双重释放检测：ax_free 前检查指针是否已在死区表，命中则触发 R_DOUBLE_FREE（112）。
 *  2. Redzone 越界检查：每次分配在用户数据前后各加 AX_REDZONE_SIZE 字节守护区（填 0xAA），
 *     free 时校验守护区未被篡改，篡改则触发 R_INDEX（缓冲区溢出）。
 *  3. Quarantine 延迟释放：free 不立即调用 libc free，而是将块入 quarantine 表并
 *     毒化用户数据（填 0xDD），表满时释放最旧条目。降低 UAF 被内存复用掩盖的概率，
 *     配合 ax_ptr_check 的死区表检查，使 use-after-free 更易被捕获。
 *
 * 布局（每次分配，AX_REDZONE_SIZE=32 保证用户数据 16 字节对齐）：
 *   [real_ptr: void*][alloc_size: int64_t][guard1: 32B 0xAA][用户数据: size][guard2: 32B 0xAA]
 * 返回指针指向用户数据区。
 */
#ifdef AX_GUARD_MEM
#ifndef AX_REDZONE_SIZE
#define AX_REDZONE_SIZE 32
#endif
#ifndef AX_REDZONE_GUARD
#define AX_REDZONE_GUARD 0xAAu
#endif
#ifndef AX_QUARANTINE_POISON
#define AX_QUARANTINE_POISON 0xDDu
#endif
#ifndef AX_MAX_QUARANTINE
#define AX_MAX_QUARANTINE 256
#endif
#endif /* AX_GUARD_MEM */

/* ---------------- 自定义分配器后端（B4） ----------------
 * ax_alloc/ax_calloc/ax_free 默认转发 malloc/calloc/free（或 AX_TRACK_MEM 追踪版）。
 * 通过 ax_alloc_set_backend 可把底层内存来源整体替换为静态池 / 帧 arena / 自定义实现。
 * 典型用法：程序初始化期设置一次，运行期不更换（全局状态，非线程局部）。
 * alloc/calloc/free 三个回调全部非空才生效；传全 NULL 恢复默认 malloc/free。
 * ctx 为不透传用户上下文（如静态池指针），由回调自行解释。
 */
typedef void* (*ax_alloc_fn)(int64_t size, void* ctx);
typedef void* (*ax_calloc_fn)(int64_t n, int64_t size, void* ctx);
typedef void  (*ax_free_fn)(void* p, void* ctx);
void ax_alloc_set_backend(ax_alloc_fn alloc, ax_calloc_fn calloc_fn,
                          ax_free_fn free_fn, void* ctx);

/* 内置 bump 静态池（纯 C11，无 malloc）：用户自备缓冲区，初始化后 ax_alloc 从中
 * 线性分配；pool_reset 一次性归还全部（O(1)）。适合嵌入式固定内存 / 帧循环。
 * 全局单池（嵌入式常见形态），`ax_bump_use` 同时把全局分配后端切到该池：
 * 池耗尽时返回 NULL → ax_alloc 触发 ax_oom（R100），不会退回 malloc。
 * `ax_bump_release` 恢复默认 malloc/free 后端。 */
typedef struct {
    unsigned char* base;
    int64_t        size;
    int64_t        used;
} ax_bump_pool;
void  ax_bump_init(ax_bump_pool* pool, void* buffer, int64_t size);
void* ax_bump_alloc(ax_bump_pool* pool, int64_t size);
void  ax_bump_reset(ax_bump_pool* pool);
void  ax_bump_use(void* buffer, int64_t size);  /* 全局单池 + 切换后端 */
void  ax_bump_use_malloc(int64_t size);         /* 内部 malloc 建池 + 切换后端（池随进程退出回收） */
void  ax_bump_reset_global(void);               /* 重置全局池 used=0 */
void  ax_bump_release(void);                    /* 恢复默认后端（不释放池内存，池上对象仍有效） */

/* ---------------- 内存泄漏检测（仅调试构建） ----------------
 * 定义 AX_TRACK_MEM 启用分配追踪。axc run 生成的 main 包装器会在
 * 退出前调用 ax_rt_dump_leaks() 打印未释放的分配记录。生产构建
 * 不定义此宏，ax_alloc/ax_calloc/ax_free 直接转发 malloc/free，
 * 零运行时开销，不影响 axlang“无运行时 GC”原则。
 */
void ax_rt_dump_leaks(void);
#ifdef AX_TRACK_MEM
#define AX_MAX_ALLOC_RECORDS 4096

typedef struct {
    void*       ptr;
    int64_t     size;
    const char* file;
    int         line;
#ifdef _WIN32
    void*       callstack[16];
    int         callstack_depth;
#endif
} ax_alloc_record;

void* ax_alloc_tracked(int64_t size, const char* file, int line);
void* ax_calloc_tracked(int64_t n, int64_t size, const char* file, int line);
void  ax_free_tracked(void* p);
#endif

typedef struct { int64_t hi; uint64_t lo; } ax_i128;

typedef struct { ax_i128 coeff; int32_t scale; int32_t _pad; } ax_dec;

#define ROUND_HALF_UP   0
#define ROUND_HALF_EVEN 1
#define ROUND_DOWN      2

/* ---------------- 字符串（Rt-6，SSO 短字符串内嵌）---------------
 * ax_str：24 字节，bit63=1 堆模式（heap 指向 NUL 结尾缓冲），
 * bit63=0 内嵌模式（buf 直接存字符，低 6 位为长度，0~15 字节）。
 * 短字符串（≤15 字节）不触碰 malloc，避免每次创建/拷贝的堆分配开销，
 * 预期 20-50% 字符串场景提升。
 */
#define AX_STR_SSO_MAX 15
#define AX_STR_HEAP_FLAG (1ULL << 63)

typedef struct {
    uint64_t tag;            /* bit63=1 堆；bit63=0 内嵌，低 6 位=长度 */
    const uint8_t* heap;     /* 堆模式：指向 NUL 结尾缓冲区（bit63=0 时无效） */
    uint8_t buf[AX_STR_SSO_MAX]; /* 内嵌模式：直接存储字符（bit63=1 时无效） */
} ax_str;

/* ax_str 访问器（纯标准 C11 inline，跨 TU 可内联） */
static inline int ax_str_is_heap(ax_str s) { return (s.tag & AX_STR_HEAP_FLAG) != 0; }
static inline int ax_str_is_inline(ax_str s) { return (s.tag & AX_STR_HEAP_FLAG) == 0; }
static inline int64_t ax_str_len(ax_str s) {
    if (ax_str_is_heap(s)) return (int64_t)(s.tag & ~AX_STR_HEAP_FLAG);
    return (int64_t)(s.tag & 0x3F);
}
/* ax_str_data：取 ax_str 字节数据指针（s 可为变量、形参、*p、a[i]、结构体字段等左值）。
 * 必须以宏实现（取实参自身地址），不能写成按值传参的 inline 函数：
 * -O0 下该函数不内联时，形参副本位于被调函数栈帧，其 buf 在返回后失效，
 * 并会被同栈区的后续调用覆盖（曾导致 containsAny/indexAny 等多字符集误判、
 * 同一函数内先后取两个 ax_str 数据指针时后者覆盖前者）。
 * 纯标准 C11，不使用 GNU/Clang 扩展。 */
static inline const uint8_t* ax_str_data_ptr(const ax_str* sp) {
    if (sp->tag & AX_STR_HEAP_FLAG) return sp->heap;
    return (const uint8_t*)((const char*)sp + offsetof(ax_str, buf));
}
#define ax_str_data(s) ax_str_data_ptr(&(s))
static inline ax_str ax_str_make_heap(const uint8_t* p, int64_t len) {
    ax_str s; s.tag = AX_STR_HEAP_FLAG | (uint64_t)len; s.heap = p; return s;
}
static inline ax_str ax_str_make_inline(const uint8_t* p, int64_t len) {
    ax_str s; s.tag = (uint64_t)(len & 0x3F);
    if (len > 0) memcpy((uint8_t*)((char*)(&s) + offsetof(ax_str, buf)), p, (size_t)len);
    return s;
}
static inline ax_str ax_str_empty(void) {
    ax_str s; s.tag = 0; return s; /* tag=0 → 内嵌，len=0 */
}

static inline ax_str ax_str_make_lit(const uint8_t* p, int64_t n) {
    if (n <= 0) return ax_str_empty();
    if (n <= AX_STR_SSO_MAX) return ax_str_make_inline(p, n);
    return ax_str_make_heap(p, n); /* 字面量不登记 owned 表，不拥有缓冲 */
}

/* AX_S(s)：将 C 字符串字面量转为 ax_str（不拷贝，不登记 owned 表，仅用于只读字面量）。 */
#define AX_S(s) ax_str_make_lit((const uint8_t*)(s), (int64_t)(sizeof(s) - 1))

ax_str  ax_str_from_bytes(const uint8_t* p, int64_t n);
ax_str  ax_str_from_cstr(const char* s);
/* ax_str_dup：深拷贝——copy 语义赋值与容器元素入存用，源与目标各持独立缓冲，
   作用域 drop 互不影响。空串/空视图原样返回。 */
ax_str  ax_str_dup(ax_str s);
ax_str  ax_env_utf8(const char* name);      /* 环境变量 → UTF-8（Windows 走宽字符） */
void    ax_console_utf8(void);              /* main 入口调用：Windows 控制台切 UTF-8 */
/* ---- 字符串释放（自有缓冲区登记表，见 axrt_str.c） ----
 * ax_str_free：释放 s 当前持有的堆缓冲区——仅当该缓冲区由运行时分配且在册；
 * 字面量（AX_S）与指向他人缓冲区的视图不在册，调用为空操作，绝不会 free 错内存。
 * 释放后把 s 置空，重复 free 与同一缓冲区的其他视图再 free 都是空操作。
 * 契约（0.0.32 起）：codegen 对变量赋值/容器元素入存发 ax_str_dup 深拷贝，
 * 局部 string 离开作用域自动 ax_str_free——语言层 copy 语义由运行时落实。 */
void    ax_str_free(ax_str* s);
/* 登记表维护（一般由运行时自动调用；ax_arena_adopt 收养块时注销，
 * 使该块改由 arena 统一释放，free() 对它退化为空操作）。
 * ax_str_owned_remember 按 (指针, 长度) 登记，ax_str_free 仅在两者均匹配时释放——
 * 从而避免 index-0 view（指针相同但长度更小）误释放整个 buffer。
 * ax_str_owned_forget 按指针注销（长度不限），供 ax_free 调用。 */
void    ax_str_owned_remember(const void* p, int64_t len);
void    ax_str_owned_forget(const void* p);
int64_t ax_str_len_cp(ax_str s);
static inline int64_t ax_str_byte_len(ax_str s) { return ax_str_len(s); }
static inline int64_t ax_str_byte_at(ax_str s, int64_t i) {
    if (i < 0 || i >= ax_str_len(s)) return -1;
    return (int64_t)ax_str_data(s)[i];
}
ax_str  ax_str_concat(ax_str a, ax_str b);
static inline int ax_str_eq(ax_str a, ax_str b) {
    int64_t la = ax_str_len(a), lb = ax_str_len(b);
    if (la != lb) return 0;
    if (la == 0) return 1;
    const uint8_t* da = ax_str_is_heap(a) ? a.heap
        : (const uint8_t*)((const char*)(&a) + offsetof(ax_str, buf));
    const uint8_t* db = ax_str_is_heap(b) ? b.heap
        : (const uint8_t*)((const char*)(&b) + offsetof(ax_str, buf));
    return memcmp(da, db, (size_t)la) == 0;
}
static inline int ax_str_cmp(ax_str a, ax_str b) {
    int64_t la = ax_str_len(a), lb = ax_str_len(b);
    int64_t n = la < lb ? la : lb;
    const uint8_t* da = ax_str_is_heap(a) ? a.heap
        : (const uint8_t*)((const char*)(&a) + offsetof(ax_str, buf));
    const uint8_t* db = ax_str_is_heap(b) ? b.heap
        : (const uint8_t*)((const char*)(&b) + offsetof(ax_str, buf));
    int r = n ? memcmp(da, db, (size_t)n) : 0;
    if (r != 0) return r < 0 ? -1 : 1;
    if (la == lb) return 0;
    return la < lb ? -1 : 1;
}
ax_str  ax_str_slice_cp(ax_str s, int64_t from, int64_t to);
int     ax_str_at(ax_str s, int64_t i, ax_str* out);
int     ax_str_codepoint_at(ax_str s, int64_t i, int32_t* out);
int     ax_str_from_codepoint(int32_t cp, ax_str* out);
int     ax_str_contains(ax_str s, ax_str sub);
/* string.ContainsRune：判断 s 是否包含码点 cp，对标 Go strings.ContainsRune，按 UTF-8 码点比较 */
int     ax_str_contains_rune(ax_str s, int32_t cp);
/* 字符集查找（对标 Go strings.ContainsAny / IndexAny，按 UTF-8 码点） */
int     ax_str_contains_any(ax_str s, ax_str chars);  /* s 是否包含 chars 中任意字符，1=是 0=否 */
int64_t ax_str_index_any(ax_str s, ax_str chars);     /* 首次出现 chars 中任意字符的码点索引，未找到返回 -1 */
int64_t ax_str_last_index_any(ax_str s, ax_str chars); /* 最后出现 chars 中任意字符的码点索引，未找到返回 -1 */
/* 子串计数（对标 Go strings.Count，非重叠） */
int64_t ax_str_count(ax_str s, ax_str substr);        /* 非重叠出现次数 */
/* 子串查找：按 UTF-8 码点索引返回，未找到返回 -1；空子串匹配索引 0 */
int64_t ax_str_index_of(ax_str s, ax_str sub);
int64_t ax_str_last_index_of(ax_str s, ax_str sub);
ax_str* ax_str_split(ax_str s, ax_str sep, int64_t* n);
ax_str  ax_str_trim(ax_str s);

/* 去除左侧/右侧字符集中的字符（对标 Go strings.TrimLeft/TrimRight，
 * 按 UTF-8 码点遍历，cutset 中任意字符会被去除；返回新字符串） */
ax_str  ax_str_trim_left(ax_str s, ax_str cutset);
ax_str  ax_str_trim_right(ax_str s, ax_str cutset);

/* 去除前缀/后缀（对标 Go strings.TrimPrefix/TrimSuffix，按字节匹配，
 * 去除后返回剩余部分；不匹配则返回原字符串副本） */
ax_str  ax_str_trim_prefix(ax_str s, ax_str prefix);
ax_str  ax_str_trim_suffix(ax_str s, ax_str suffix);

/* 分割（返回 ax_arr，元素为 ax_str） */
ax_str* ax_str_split_n(ax_str s, ax_str sep, int64_t n, int64_t* out_n);
ax_str* ax_str_split_after(ax_str s, ax_str sep, int64_t* n);

/* 标题大写：每个单词首字母大写（对标 Go strings.Title，仅处理 ASCII） */
ax_str  ax_str_title(ax_str s);

/* 字符映射：对每个字符调用 mapping 函数（对标 Go strings.Map，
 * mapping 为 int->int 的 C 函数指针；axlang int 映射为 int64_t） */
ax_str  ax_str_map(ax_str s, int64_t (*mapping)(int64_t));

/* 大小写转换 */
ax_str  ax_str_to_upper(ax_str s);
ax_str  ax_str_to_lower(ax_str s);

/* 单字符大小写转换（对标 Go strings.ToUpperRune/ToLowerRune / C toupper/tolower，
 * 仅处理 ASCII 范围：a-z<->A-Z，非 ASCII 码点原样返回；标准 C11 实现。
 * 做成 static inline 以消除单字符转换的函数调用开销（热点）。 */
static inline int64_t ax_str_to_upper_rune(int64_t c) {
    if (c >= (int64_t)'a' && c <= (int64_t)'z') return c - (int64_t)'a' + (int64_t)'A';
    return c;
}
static inline int64_t ax_str_to_lower_rune(int64_t c) {
    if (c >= (int64_t)'A' && c <= (int64_t)'Z') return c - (int64_t)'A' + (int64_t)'a';
    return c;
}

/* 忽略大小写的字符串相等比较（对标 Go strings.EqualFold，仅处理 ASCII 大小写，
 * 非 ASCII 字符按字节比较；相等返回 1，否则返回 0） */
static inline int ax_str_equal_fold(ax_str a, ax_str b) {
    int64_t la = ax_str_len(a), lb = ax_str_len(b);
    if (la != lb) return 0;
    const uint8_t* ap = ax_str_is_heap(a) ? a.heap
        : (const uint8_t*)((const char*)(&a) + offsetof(ax_str, buf));
    const uint8_t* bp = ax_str_is_heap(b) ? b.heap
        : (const uint8_t*)((const char*)(&b) + offsetof(ax_str, buf));
    for (int64_t i = 0; i < la; i++) {
        uint8_t ca = ap[i] >= 'A' && ap[i] <= 'Z' ? (uint8_t)(ap[i] - 'A' + 'a') : ap[i];
        uint8_t cb = bp[i] >= 'A' && bp[i] <= 'Z' ? (uint8_t)(bp[i] - 'A' + 'a') : bp[i];
        if (ca != cb) return 0;
    }
    return 1;
}

/* 前缀/后缀判断 */
static inline int ax_str_starts_with(ax_str s, ax_str prefix) {
    int64_t sl = ax_str_len(s), pl = ax_str_len(prefix);
    if (pl == 0) return 1;
    if (pl > sl) return 0;
    const uint8_t* sp = ax_str_is_heap(s) ? s.heap
        : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
    const uint8_t* pp = ax_str_is_heap(prefix) ? prefix.heap
        : (const uint8_t*)((const char*)(&prefix) + offsetof(ax_str, buf));
    return memcmp(sp, pp, (size_t)pl) == 0 ? 1 : 0;
}
static inline int ax_str_ends_with(ax_str s, ax_str suffix) {
    int64_t sl = ax_str_len(s), pl = ax_str_len(suffix);
    if (pl == 0) return 1;
    if (pl > sl) return 0;
    const uint8_t* sp = ax_str_is_heap(s) ? s.heap
        : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
    const uint8_t* spp = ax_str_is_heap(suffix) ? suffix.heap
        : (const uint8_t*)((const char*)(&suffix) + offsetof(ax_str, buf));
    return memcmp(sp + sl - pl, spp, (size_t)pl) == 0 ? 1 : 0;
}

/* 字符属性判断（对标 C <ctype.h> isdigit/isalpha/isspace/islower/isupper/isalnum，
 * 作用于整个字符串：所有字符均满足返回 1，否则返回 0；空字符串返回 0） */
int     ax_str_is_digit(ax_str s);
int     ax_str_is_alpha(ax_str s);
int     ax_str_is_space(ax_str s);
int     ax_str_is_lower(ax_str s);
int     ax_str_is_upper(ax_str s);
int     ax_str_is_alnum(ax_str s);

/* 连接数组（用 s 作为分隔符） */
ax_str  ax_str_join(ax_str sep, ax_str* parts, int64_t n);

/* 替换所有出现 */
ax_str  ax_str_replace(ax_str s, ax_str old, ax_str new);

/* 重复 n 次 */
ax_str  ax_str_repeat(ax_str s, int64_t n);
ax_str  ax_str_of_int(int64_t v);
ax_str  ax_str_of_uint(uint64_t v);
static inline ax_str ax_str_of_bool(int v) {
    if (v) return ax_str_make_lit((const uint8_t*)"true", 4);
    return ax_str_make_lit((const uint8_t*)"false", 5);
}
ax_str  ax_str_of_f64(double v);
ax_str  ax_str_of_dec(double v);
/* 裸机（AX_FREESTANDING）公共控制台输出：axrt_bm.c 实现，经控制台钩子
 * （ax_bm_set_console_write）发出；hosted 构建不引用。 */
void    ax_bm_write_console(const char* s, unsigned n);

/* 标准输出/错误：按值接收 ax_str，定义为头文件内 static inline，使调用点
 *（生成的 main.c 与 stdlib io.c）在编译期即看到完整 ax_str 布局并内联，
 * 从而避免跨编译单元按值传 ax_str 时 GCC -O2 误算 s.buf 偏移量（把 heap
 * 指针当 buf 读取，导致字符串输出乱码）。axrt_syms.c 保留等价的外部
 * 定义，供未能内联时链接。纯标准 C11，无 GNU/Clang 扩展。 */
static inline void ax_write_stdout(ax_str s) {
    if (ax_str_len(s) > 0) {
        /* GCC -O2 会误算按值传递的 ax_str 中 s.buf 的字段偏移（把 heap 指针
         * 当成 buf 起始），导致短字符串（SSO）输出为二进制乱码。通过对象
         * 首地址 + offsetof 定位 buf，绕过字段访问的 SRA 优化缺陷；heap
         * 指针为标量字段不受影响。纯标准 C11，无 GNU/Clang 扩展。 */
        const uint8_t* d = ax_str_is_heap(s) ? s.heap
            : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
#if defined(AX_FREESTANDING)
        ax_bm_write_console((const char*)d, (unsigned)ax_str_len(s));
#else
        fwrite(d, 1, (size_t)ax_str_len(s), stdout);
#endif
    }
}

static inline void ax_write_stderr(ax_str s) {
    if (ax_str_len(s) > 0) {
        const uint8_t* d = ax_str_is_heap(s) ? s.heap
            : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
#if defined(AX_FREESTANDING)
        ax_bm_write_console((const char*)d, (unsigned)ax_str_len(s));
#else
        fwrite(d, 1, (size_t)ax_str_len(s), stderr);
#endif
    }
}

/* 字符串构建器（B-13） */
typedef struct { uint8_t* buf; int64_t len, cap; } ax_sb;
void   ax_sb_init(ax_sb* b);
void   ax_sb_push(ax_sb* b, ax_str s);
void   ax_sb_push_byte(ax_sb* b, uint8_t c);
void   ax_sb_push_cstr(ax_sb* b, const char* s);
void   ax_sb_push_int(ax_sb* b, int64_t v);
void   ax_sb_push_uint(ax_sb* b, uint64_t v);
void   ax_sb_push_f64(ax_sb* b, double v);
void   ax_sb_push_f64_n(ax_sb* b, double v, int32_t digits);
void   ax_sb_push_dec(ax_sb* b, ax_dec v);
void   ax_sb_push_dec_n(ax_sb* b, ax_dec v, int32_t digits);
ax_str ax_sb_finish(ax_sb* b);

/* ---------------- decimal（Rt-7） ---------------- */
ax_dec ax_dec_from_i64(int64_t v);
ax_dec ax_dec_from_parts(ax_i128 coeff, int32_t scale);
ax_dec ax_dec_lit(const char* digits, int32_t scale);
ax_dec ax_dec_parse(ax_str s, int* ok);
ax_str ax_dec_to_str(ax_dec v);
ax_dec ax_dec_add(ax_dec a, ax_dec b);
ax_dec ax_dec_sub(ax_dec a, ax_dec b);
ax_dec ax_dec_mul(ax_dec a, ax_dec b);
ax_dec ax_dec_div_exact(ax_dec a, ax_dec b, const char* f, int l, int c);
ax_dec ax_dec_div_round(ax_dec a, ax_dec b, int32_t digits, int mode);
ax_dec ax_dec_rem(ax_dec a, ax_dec b);
ax_dec ax_dec_round(ax_dec a, int32_t digits, int mode);
int    ax_dec_cmp(ax_dec a, ax_dec b);
int64_t ax_dec_to_i64(ax_dec a, const char* f, int l, int c);
double ax_dec_to_f64(ax_dec v);
double ax_dec_as_double(ax_dec v);

/* ---------------- 数组（Rt-8） ---------------- */
typedef struct { int64_t len, cap; void* data; } ax_arr;

void  ax_arr_init(ax_arr* a);
static inline void ax_arr_push(ax_arr* a, const void* v, int64_t esz) {
    if (a->len >= a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        void* nd = ax_alloc(cap * esz);
        if (a->len > 0) memcpy(nd, a->data, (size_t)(a->len * esz));
        if (a->data) ax_free(a->data);
        a->data = nd;
        a->cap = cap;
    }
    memcpy((uint8_t*)a->data + a->len * esz, v, (size_t)esz);
    a->len++;
}
void* ax_arr_at(ax_arr* a, int64_t i, int64_t esz, const char* f, int l, int c);
int   ax_arr_try_at(ax_arr* a, int64_t i, int64_t esz, void* out);
void  ax_arr_pop(ax_arr* a, void* out, int64_t esz, const char* f, int l, int c);
void  ax_arr_remove(ax_arr* a, int64_t i, int64_t esz, const char* f, int l, int c);
void  ax_arr_clear(ax_arr* a);
void  ax_arr_from(void* out, const void* src, int64_t n, int64_t esz);
ax_arr ax_arr_of(const void* src, int64_t n, int64_t esz);
static inline int ax_arr_eq(const ax_arr* a, const ax_arr* b, int64_t esz) {
    if (a->len != b->len) return 0;
    if (a->len == 0) return 1;
    if (a->data == NULL || b->data == NULL) return a->data == b->data;
    for (int64_t i = 0; i < a->len; i++) {
        const void* pa = (const uint8_t*)a->data + i * esz;
        const void* pb = (const uint8_t*)b->data + i * esz;
        if (memcmp(pa, pb, (size_t)esz) != 0) return 0;
    }
    return 1;
}

/* ---------------- 字节数组（Rt-7，对标 Go bytes，元素为 uint8_t，C 层为 ax_arr） ---------------- */
/* 判断 s 是否包含子片 sub（按字节比较） */
bool    ax_bytes_contains(ax_arr s, ax_arr sub);
/* 判断两个字节数组是否相等（长度相同且所有字节相同） */
bool    ax_bytes_equal(ax_arr a, ax_arr b);
/* 查找子片 sub 在 s 中首次出现的索引，未找到返回 -1 */
int64_t ax_bytes_index(ax_arr s, ax_arr sub);
/* 按分隔符 sep 分割 s，返回 ax_arr（元素为 ax_arr，每个元素是一个子片） */
ax_arr  ax_bytes_split(ax_arr s, ax_arr sep);
/* 去除 s 首尾的空白字节，返回新数组 */
ax_arr  ax_bytes_trim_space(ax_arr s);
/* 将 s 中的 ASCII 小写字母转为大写，返回新数组 */
ax_arr  ax_bytes_to_upper(ax_arr s);
/* 将 s 中的 ASCII 大写字母转为小写，返回新数组 */
ax_arr  ax_bytes_to_lower(ax_arr s);
/* 将 s 重复 count 次，返回新数组 */
ax_arr  ax_bytes_repeat(ax_arr s, int64_t count);

/* 字符串分割（对标 Go strings.Fields，按空白符分割，返回 ax_arr，元素为 ax_str） */
ax_arr ax_str_fields(ax_str s);

/* math 扩展（对标 Go math.Sign / math.Mod，纯 C11，无 GNU/Clang 扩展） */
int   ax_math_sign(double x);   /* x>0→1，x<0→-1，否则（含 0/NaN）→0 */
double ax_math_mod(double x, double y); /* 浮点余数，语义同 C fmod：符号同 x，幅值 < |y| */
/* math.Log10 / math.Exp2 直接映射到 C11 log10/exp2，无需运行时封装；
 * math.IsNaN / math.IsInf 需布尔/符号判断，以下给 C11 封装。 */
int   ax_math_isnan(double x);   /* C11 isnan：x 为 NaN 返回 1，否则 0 */
int   ax_math_isinf(double x, int sign); /* C11 isinf：sign>0 只判 +Inf，sign<0 只判 -Inf，sign==0 判任意无穷 */

/* math 扩展（对标 Go math.Signbit / math.Copysign / math.Dim / math.Ldexp，纯 C11，无 GNU/Clang 扩展） */
int   ax_math_signbit(float x);  /* C11 signbit：x 为负数（含 -0 / -NaN）返回 1，否则 0 */
float ax_math_copysign(float x, float y); /* C11 copysign：x 的幅值、y 的符号 */
float ax_math_dim(float x, float y);      /* C11 fdim：max(x - y, 0) */
float ax_math_ldexp(float x, int exp);    /* C11 ldexp：x * 2^exp */
float ax_math_frexp_frac(double x);       /* math.Frexp：返回尾数 */
int   ax_math_frexp_exp(double x);        /* math.Frexp：返回 2 的幂指数 */

/* ---------------- map（Rt-8，插入序） ---------------- */
typedef struct { uint64_t hash; void* k; void* v; } ax_mentry;

typedef struct {
    int64_t   len, cap;
    ax_mentry* entries;
    int32_t*  idx;        /* 开放寻址：存 entry 下标 +1，0 表示空 */
    int64_t   idxcap;
    uint64_t  seed;
    int64_t   ksz, vsz;
    int       khash;      /* 0=int64 1=string 2=bool 3=decimal 4=enum 5=ptr */
} ax_map;

void  ax_map_init(ax_map* m, int khash, int64_t ksz, int64_t vsz);
void* ax_map_get(ax_map* m, const void* k);
void* ax_map_get_chk(ax_map* m, const void* k, const char* f, int l, int c,
                     const char* keydesc);
int   ax_map_has(ax_map* m, const void* k);
void  ax_map_put(ax_map* m, const void* k, const void* v);
void  ax_map_remove(ax_map* m, const void* k);
void  ax_map_clear(ax_map* m);
/* 释放 map 全部内存：逐条释放键/值的副本，再释放 entries 与 idx，字段清零。
   `free(m)` 的 C 层实现；释放后该 map 可重新 init 使用。 */
void  ax_map_free(ax_map* m);
void  ax_map_delete_func(ax_map* m, int (*f)(const void* k, void* ctx), void* ctx);
/* 返回所有键的副本组成的 ax_arr（按插入顺序，元素大小为 m->ksz） */
ax_arr ax_map_keys(ax_map* m);

/* maps 模块（对标 Go maps，标准 C11 实现，Rt-8 续） */
/* 返回所有值的副本组成的 ax_arr（按插入顺序，元素大小为 m->vsz） */
ax_arr ax_map_values(ax_map* m);
/* 深拷贝 map：新建独立的 entries/idx，键值元素按 ax_map_put 浅拷贝，
 * 返回独立副本（对标 Go maps.Clone）。 */
ax_map ax_map_clone(const ax_map* m);
/* 将 src 的全部键值复制到 dst（已存在键被覆盖），对标 Go maps.Copy。 */
void ax_map_copy_into(ax_map* dst, const ax_map* src);
/* 判断两个 map 是否相等（同长度、同键且对应值相等），对标 Go maps.Equal。
 * 值比较：string 走 ax_str_eq，decimal 走 ax_dec_cmp==0，其余按字节 memcmp。 */
int ax_map_equal(const ax_map* a, const ax_map* b);

/* ---------------- 装箱（Rt-9） ---------------- */
typedef struct ax_box {
    uint32_t tag;
    int64_t  size;
    void*    payload;
} ax_box;

#define AX_TAG_BOOL 1
#define AX_TAG_INT 2
#define AX_TAG_INT8 3
#define AX_TAG_INT16 4
#define AX_TAG_FLOAT 6
#define AX_TAG_DEC 7
#define AX_TAG_INT32 9
#define AX_TAG_UINT 10
#define AX_TAG_UINT8 11
#define AX_TAG_UINT16 12
#define AX_TAG_UINT32 13
#define AX_TAG_STRING 14

ax_box* ax_box_new(uint32_t tag, const void* payload, int64_t size);
/* 释放装箱对象本身与其 payload 副本。payload 内的引用型字段（数组 data /
   map entries）不在此递归释放：装箱是浅拷贝，与原变量共用同一块缓冲区，
   递归释放会造成二次释放。 */
void    ax_box_free(ax_box* b);
int64_t ax_unbox_int(ax_box* b, const char* f, int l, int c);
double  ax_unbox_f64(ax_box* b, const char* f, int l, int c);
ax_dec  ax_unbox_dec(ax_box* b, const char* f, int l, int c);
ax_str  ax_unbox_str(ax_box* b, const char* f, int l, int c);
int     ax_unbox_bool(ax_box* b, const char* f, int l, int c);
void*   ax_unbox_ref(ax_box* b, uint32_t want, const char* f, int l, int c);

/* ---------------- 整数运算（带溢出检查，R104） ---------------- */
int64_t ax_add_i64(int64_t a, int64_t b, const char* f, int l, int c);
int64_t ax_sub_i64(int64_t a, int64_t b, const char* f, int l, int c);
int64_t ax_mul_i64(int64_t a, int64_t b, const char* f, int l, int c);
int64_t ax_div_i64(int64_t a, int64_t b, const char* f, int l, int c);
int64_t ax_mod_i64(int64_t a, int64_t b, const char* f, int l, int c);
int64_t ax_shl_i64(int64_t a, int64_t b, const char* f, int l, int c);
int64_t ax_shr_i64(int64_t a, int64_t b, const char* f, int l, int c);
int64_t ax_neg_i64(int64_t a, const char* f, int l, int c);

/* ---------------- uint64 无溢出陷阱算术（包装语义） ---------------- */
uint64_t ax_add_u64(uint64_t a, uint64_t b);
uint64_t ax_sub_u64(uint64_t a, uint64_t b);
uint64_t ax_mul_u64(uint64_t a, uint64_t b);
uint64_t ax_div_u64(uint64_t a, uint64_t b);   /* 除以 0 时结果未定义，调用者需自行保护 */
uint64_t ax_mod_u64(uint64_t a, uint64_t b);   /* 同上 */
uint64_t ax_shl_u64(uint64_t a, uint64_t b);   /* 移位量取模 64 */
uint64_t ax_shr_u64(uint64_t a, uint64_t b);   /* 逻辑右移，移位量取模 64 */
uint64_t ax_neg_u64(uint64_t a);               /* 取反（补码，环绕） */
int64_t ax_narrow(int64_t v, int bits, int is_signed, const char* f, int l, int c);
double  ax_fadd(double a, double b);
double  ax_fsub(double a, double b);
double  ax_fmul(double a, double b);
double  ax_fdiv(double a, double b, const char* f, int l, int c);

/* ---------------- 错误 ---------------- */
typedef struct { int32_t code; ax_str msg; } ax_err;
ax_err ax_err_new(int32_t code, ax_str msg);
int     ax_err_is(ax_err err, ax_err target);
int     ax_err_as(ax_err err, ax_err* target);

/* ---------------- 标准库 intrinsic ---------------- */
typedef struct { ax_str* kv; int64_t n; } ax_row;   /* 极简 Row：扁平键值对 */
typedef struct { uint8_t tag; union { ax_row ok; ax_err err; } u; } ax_res_row;
ax_row  ax_db_query(ax_str sql, ax_str arg);
ax_res_row ax_db_query_result(ax_str sql, int64_t arg);
int     ax_row_empty(ax_row r);
ax_str  ax_row_get(ax_row r, ax_str key);
ax_dec  ax_dec_parse_or(ax_str s, ax_dec fallback);
ax_str  ax_json_stringify(ax_box* v);

/* json.MarshalIndent / json.Valid（对标 Go encoding/json，标准 C11 实现）：
 * ax_json_marshal_indent：带缩进序列化 JSON（prefix/indent 可为空串）；
 * ax_json_valid：判断 JSON 是否合法，1=合法 0=非法。 */
ax_str  ax_json_marshal_indent(ax_box* v, ax_str prefix, ax_str indent);
int     ax_json_valid(ax_str s);

/* ---------------- encoding.xml 模块（对标 Go encoding/xml，C 原语包装型） ----------------
 * ax_std_encoding_xml_marshal：对象序列化为 XML 字符串；
 * ax_std_encoding_xml_unmarshal：XML 字符串反序列化为对象，返回 0 表示成功，非 0 表示失败。
 * 底层实现在 axc/rt/encoding/axrt_encoding_xml.c。
 */
ax_str  ax_std_encoding_xml_marshal(ax_box* v);
int     ax_std_encoding_xml_unmarshal(ax_str s, ax_box** v);

int64_t ax_now_ms(void);
int64_t ax_time_now(void);  /* 当前 Unix 毫秒（time 类型，与 ax_now_ms 同值） */

/* 时间（time 类型，Unix 毫秒）：
 * ax_time_to_str 按 "YYYY-MM-DD HH:MM:SS" 格式化；
 * ax_time_format 指定 strftime 风格格式串（%Y %m %d %H %M %S 等）。 */
ax_str ax_time_to_str(int64_t ms);
ax_str ax_time_format(int64_t ms, const char* fmt);

/* 毫秒睡眠（对标 C <unistd.h> usleep / Windows Sleep） */
void ax_time_sleep(int64_t ms);

/* time.Unix / UnixMilli / Since（对标 Go time，time 为 Unix 毫秒，标准 C11 实现）： */
int64_t ax_time_from_unix(int64_t sec, int64_t nsec);   /* sec 秒 + nsec 纳秒 -> Unix 毫秒 */
int64_t ax_time_from_unix_ms(int64_t ms);               /* 毫秒 -> Unix 毫秒（与 FromUnixMs 同义） */
/* time.UnixMicro / time.UnixNano：微秒/纳秒 -> Unix 毫秒（整数除法，向零截断） */
int64_t ax_time_from_unix_us(int64_t us);               /* 微秒 -> Unix 毫秒 */
int64_t ax_time_from_unix_ns(int64_t nsec);             /* 纳秒 -> Unix 毫秒 */
int64_t ax_time_since(int64_t t);                       /* 当前 Unix 毫秒 - t */

/* 时间解析（对标 Go time.Parse / C strptime，标准 C11 实现）：
 * 解析字符串 s 按格式 fmt（%Y %m %d %H %M %S 等），返回 Unix 毫秒；
 * 失败时 tag=0 + error（code=1，msg="bad time format"）。 */
typedef struct { uint8_t tag; union { int64_t ok; ax_err err; } u; } ax_res_time;
ax_res_time ax_time_parse_result(ax_str s, ax_str fmt);

/* time.Date / time.Until（对标 Go time，标准 C11 实现，time 为 Unix 毫秒）：
 * ax_time_date 按 UTC 组装年月日时分秒纳秒 -> Unix 毫秒；
 * ax_time_until 返回 t - 当前 Unix 毫秒（t 在将来为正，已过去为负）。 */
int64_t ax_time_date(int64_t year, int64_t month, int64_t day,
                     int64_t hour, int64_t min, int64_t sec, int64_t nsec);
int64_t ax_time_until(int64_t t);   /* t - now */

/* time.Round / time.Truncate（对标 Go time.Round/Truncate，按 d 毫秒间隔舍入，
 * d <= 0 时返回 t 本身；标准 C11，无 GNU/Clang 扩展）： */
int64_t ax_time_round(int64_t t, int64_t d);   /* 四舍五入到 d 的最近整数倍 */
int64_t ax_time_truncate(int64_t t, int64_t d); /* 向零截断到 d 的整数倍 */

/* time.Parts / time.Make（分量拆解与组装，标准 C11，2026-12-24 新增）：
 *   ax_time_parts 返回 10 项 int64[]：
 *     [0]年 [1]月(1-12) [2]日 [3]时 [4]分 [5]秒 [6]毫秒(0-999)
 *     [7]星期(0=周日) [8]年内第几天(0起) [9]时区偏移秒（本地=UTC+偏移；utc!=0 时恒为 0）
 *   ax_time_make 组装 Unix 毫秒：local!=0 走 mktime 本地时区（自动夏令时）；
 *     local==0 纯算术 UTC（O(1)，支持任意年份）；越界字段自动归一化。 */
ax_arr  ax_time_parts(int64_t ms, int64_t utc);
int64_t ax_time_make(int64_t year, int64_t month, int64_t day,
                     int64_t hour, int64_t min, int64_t sec, int64_t nsec,
                     int64_t local);

/* json.Parse 的 result<map<string, object>> 形态（文稿 11.3）：
   ok 携带 ax_map（string → ax_box*），fail 携带解析错误（code=1 + 位置信息）。 */
typedef struct { uint8_t tag; union { ax_map ok; ax_err err; } u; } ax_res_map;
ax_res_map ax_json_parse_result(ax_str s);
/* ax_json_parse：对 ax 层 json.parse 的薄包装，直接返回 ax_map（出错时返回零初始化空 map）。
   避免 ax 层直接接收 ax_res_map 导致 C 后端类型不匹配（invalid initializer）。 */
ax_map ax_json_parse(ax_str s);

/* 输入 / 解析 */
int   ax_read_line(ax_str* out);          /* 0=读到, 1=EOF */
int   ax_read_file(ax_str path, ax_str* out);

/* ---------------- 非阻塞键盘输入（Rt-14） ----------------
 * ax_kbhit：检查 stdin 是否有按键可读，非阻塞。
 *   返回 1 = 有按键可读；0 = 无按键。
 * ax_getch：读取一个字符，不等待 Enter，无按键时返回 -1。
 *   两者均不改变 stdin 的阻塞属性，调用方负责在程序退出前恢复终端（如需要）。
 * Windows 实现基于 <conio.h> 的 _kbhit() / _getch()；
 * POSIX 实现基于 termios 将 stdin 设为非规范模式，配合 select() 检查可读性。
 */
int  ax_kbhit(void);      /* 0=无按键，1=有按键可读，非阻塞 */
int  ax_getch(void);      /* 读取一个字符，无按键返回 -1，不等待 Enter */

/* ---------------- 文件（Rt-13）
 * File 是内建句柄类型：语言层只允许 Read / ReadLine / Write / WriteLine / Close
 * 五个方法（文稿 11.3），不暴露 FILE*、不支持定位与模式切换。
 */
typedef struct { FILE* fp; } ax_file;

/* ---------------- bufio 模块（对标 Go bufio，P2） ----------------
 * axlang 的 Reader/Writer 即 File 句柄（ax_file*），bufio 函数接收并返回 File。
 * 本版本建立 API：在 C 层返回同一句柄，缓冲由底层 FILE* 的 stdio 缓冲提供。
 * 后续版本可在此基础上增加显式 ax_buf_reader/ax_buf_writer 结构体与可配置缓冲大小。
 */
ax_file* ax_file_buf_reader(ax_file* f);  /* 创建缓冲读取器，对标 Go bufio.NewReader */
ax_file* ax_file_buf_writer(ax_file* f);  /* 创建缓冲写入器，对标 Go bufio.NewWriter */
ax_file* ax_file_buf_scanner(ax_file* f); /* 创建扫描器，对标 Go bufio.NewScanner */

/* 模式：0=只读 1=写（新建或截断） 2=追加。失败时 tag=0 + error.IO。 */
typedef struct { uint8_t tag; union { ax_file* ok; ax_err err; } u; } ax_res_file;
ax_res_file ax_file_open_result(ax_str path, int mode);

/* 便捷打开函数：成功返回 ax_file* 句柄，失败返回 NULL（ax 标准库 ax_std_* 包装层使用）。
 * 与 ax_file_open_result 等价，但直接返回句柄而不暴露 result 结构。 */
ax_file* ax_file_open(ax_str path);       /* mode=0 只读 */
ax_file* ax_file_create(ax_str path);     /* mode=1 写（新建或截断） */
ax_file* ax_file_append(ax_str path);     /* mode=2 追加 */
ax_file* ax_file_tempfile_handle(ax_str dir, ax_str prefix); /* 便捷：直接返回 ax_file* 句柄，失败返回 NULL */

int     ax_file_read_all(ax_file* f, ax_str* out);   /* 0=读到末尾 1=读失败 */
ax_str  ax_file_read_all_val(ax_file* f);             /* 返回 ax_str，供 ax 标准库调用（接收句柄指针）*/
int     ax_file_read_line(ax_file* f, ax_str* out);  /* 0=读到一行 1=EOF 或失败 */
ax_str  ax_file_read_line_val(ax_file* f);           /* 读取一行并直接返回 ax_str，失败/EOF 返回空串 */
int64_t ax_file_write(ax_file* f, ax_str s);         /* >=0 写入字节数，<0 失败 */
int64_t ax_file_write_line(ax_file* f, ax_str s);    /* 同上，末尾补 '\n' */
void    ax_file_close(ax_file* f);                   /* 内部用：按值关闭；调用后原指针不可再解引用 */
void    ax_file_close_ref(ax_file* f);              /* 关闭文件句柄 */

/* 文件/目录操作（对标 C <stdio.h>/<stdlib.h> remove/rename/mkdir） */
int     ax_file_remove(ax_str path);                 /* 0=成功 1=失败 */
int     ax_file_rename(ax_str old_path, ax_str new_path); /* 0=成功 1=失败 */
int     ax_file_exists(ax_str path);                 /* 1=存在 0=不存在 */
int     ax_dir_create(ax_str path);                  /* 0=成功 1=失败 */
/* 文件/目录类型判断（对标 Go os.Stat+FileInfo.IsDir）：1=是 0=否 */
int     ax_file_is_dir(ax_str path);                 /* 1=目录 0=否或不存在 */
int     ax_file_is_file(ax_str path);                /* 1=常规文件 0=否或不存在 */
/* 文件大小（字节），对标 Go os.Stat+FileInfo.Size；失败返回 -1（标准 C11 stat/st_size）。 */
int64_t ax_file_size(ax_str path);                   /* 字节数，失败返回 -1 */
/* 最后修改时间（Unix 毫秒），对标 Go os.Stat+FileInfo.ModTime；失败返回 -1。 */
int64_t ax_file_modtime(ax_str path);                /* Unix 毫秒，失败返回 -1 */
/* 将整个字符串写入文件（创建/截断），0=成功 1=失败 */
int     ax_file_write_all(ax_str path, ax_str s);

/* 修改文件权限，对标 Go os.Chmod / C chmod；0=成功 1=失败。 */
int     ax_file_chmod(ax_str path, int mode);
/* 修改访问/修改时间，对标 Go os.Chtimes；0=成功 1=失败。 */
int     ax_file_chtimes(ax_str path, int64_t atime, int64_t mtime);
/* 创建临时文件，对标 Go os.CreateTemp；返回 result<File>。 */
ax_res_file ax_file_tempfile(ax_str dir, ax_str prefix);

/* ---------------- os 模块（对标 Go os/stdLib stdlib） ---------------- */
/* 读环境变量，未设置返回空字符串 */
ax_str  ax_os_getenv(ax_str name);
/* 用户主目录，对标 Go os.UserHomeDir：Windows 读 USERPROFILE，Unix 读 HOME；未设置返回空串 */
ax_str  ax_os_user_home_dir(void);
/* 查询当前用户信息，对标 Go os/user.Current；返回用户名字符串，失败返回空串 */
ax_str  ax_os_user_current(void);
/* 根据用户名查询用户信息，对标 Go os/user.Lookup；返回用户名字符串，失败返回空串 */
ax_str  ax_os_user_lookup(ax_str username);
/* 终止进程，对标 C exit() */
void    ax_os_exit(int code);
/* 命令行参数：main 包装器会在进入 main 前调用 ax_os_set_args 设置；
 * ax_os_args 返回 argv[1..] 组成的 ax_arr（元素为 ax_str，浅拷贝）。 */
void    ax_os_set_args(ax_arr* args);
ax_arr  ax_os_args(void);
/* 当前工作目录：失败返回空字符串 */
ax_str  ax_os_getwd(void);
/* 改变当前工作目录：0=成功，1=失败 */
int     ax_os_chdir(ax_str path);

/* os 进程/环境扩展（对标 Go os）： */
int     ax_os_getpid(void);     /* 当前进程 ID */
int     ax_os_getppid(void);    /* 父进程 ID（Windows 走进程快照，Unix getppid） */
ax_str  ax_os_hostname(void);   /* 主机名，失败返回空串 */
ax_arr  ax_os_environ(void);    /* 环境变量列表 "KEY=VALUE"，元素为 ax_str（Windows 遍历宽字符环境块，UTF-8 输出） */
/* 环境变量读写（对标 Go os.Setenv/os.Unsetenv）：0=成功，1=失败 */
int     ax_os_setenv(ax_str name, ax_str value);  /* 设置环境变量 */
int     ax_os_unsetenv(ax_str name);              /* 删除环境变量 */

/* os 缓存目录 / 页面 / 用户身份 / 可执行文件扩展（对标 Go os.UserCacheDir 等，
 * Windows 下 uid/gid/getgroups 暂无对应，返回 0 / 空数组；标准 C11 + 平台 API，无 GNU/Clang 扩展） */
ax_str  ax_os_user_cache_dir(void);    /* 用户缓存目录：Windows LOCALAPPDATA/USERPROFILE，Unix XDG_CACHE_HOME/$HOME/.cache */
ax_str  ax_os_user_config_dir(void);   /* 用户配置目录：Windows APPDATA/USERPROFILE，Unix XDG_CONFIG_HOME/$HOME/.config */
ax_str  ax_os_temp_dir(void);          /* 临时目录：Windows TEMP/TMP，Unix TMPDIR 回退 /tmp（对标 Go os.TempDir） */
int     ax_os_getpagesize(void);       /* 系统页面大小（字节） */
int     ax_os_getuid(void);            /* 用户 ID（Windows 返回 0） */
int     ax_os_getgid(void);            /* 组 ID（Windows 返回 0） */
int     ax_os_geteuid(void);           /* 有效用户 ID（Windows 返回 0） */
int     ax_os_getegid(void);           /* 有效组 ID（Windows 返回 0） */
ax_arr  ax_os_getgroups(void);         /* 用户所属组 ID 列表（Windows 返回空数组） */
ax_str  ax_os_executable(void);        /* 当前可执行文件路径 */

/* ---------------- rand 模块（对标 Go math/rand）------------ */
/* 设置随机种子 */
void    ax_rand_seed(int64_t seed);
/* [0, n) 范围内的随机整数；n<=0 时返回 0 */
int64_t ax_rand_int(int64_t n);
/* [0, 1) 范围内的随机浮点数 */
double  ax_rand_float(void);

/* ---------------- sort 模块（对标 Go sort） ---------------- */
/* 原地升序排序（标准 C qsort）；data 指向 ax_arr.data，len 为元素个数 */
void    ax_sort_int(int64_t* data, int64_t len);
void    ax_sort_str(ax_str* data, int64_t len);
/* 浮点数切片升序排序，对标 Go sort.Float64s；标准 C qsort，NaN 位置未指定（与 Go 一致）。 */
void    ax_sort_float(double* data, int64_t len);
/* 判断整数/字符串切片是否已按升序排列，对标 Go sort.IntsAreSorted / sort.StringsAreSorted；
 * 返回 1=已排序 0=未排序；空/单元素切片返回 1。标准 C11 实现。 */
int     ax_sort_ints_are_sorted(const int64_t* data, int64_t len);
int     ax_sort_strings_are_sorted(const ax_str* data, int64_t len);
/* 二分查找：在已升序排列的整数/字符串切片中查找 x，对标 Go sort.SearchInts / sort.SearchStrings；
 * 找到返回下标，未找到返回 -1。要求输入切片已按升序排序，否则结果未定义。标准 C11 实现。 */
int64_t ax_sort_search_ints(const int64_t* data, int64_t len, int64_t x);
int64_t ax_sort_search_strings(const ax_str* data, int64_t len, ax_str x);
/* 数组原地反转，对标 Go slices.Reverse。data 指向 ax_arr.data，len 为元素个数，esz 为元素字节大小。 */
void    ax_arr_reverse(void* data, int64_t len, int64_t esz);

/* 数组深拷贝，返回独立副本（对标 clone 语义，原数组不受影响） */
ax_arr  ax_arr_clone(const ax_arr* a, int64_t esz);
/* 在索引 i 处插入元素 v，后续元素后移（对标 slices.Insert） */
void    ax_arr_insert(ax_arr* a, int64_t i, const void* v, int64_t esz, const char* f, int l, int c);
/* 用指定值 v 填充所有元素（对标 slices.Fill 语义） */
void    ax_arr_fill(ax_arr* a, const void* v, int64_t esz);
/* 调整长度为 n，不足时零初始化新增元素，超出时截断 */
void    ax_arr_resize(ax_arr* a, int64_t n, int64_t esz);
/* 数组合并：将 b 的所有元素追加到 a 末尾 */
void    ax_arr_merge(ax_arr* a, const ax_arr* b, int64_t esz);
void    ax_arr_delete_range(ax_arr* a, int64_t i, int64_t j, int64_t esz, const char* f, int l, int c);
/* int[] 聚合：求最小/最大/求和，空数组分别返回 0/0/0 */
int64_t ax_arr_min_int(const int64_t* data, int64_t len);
int64_t ax_arr_max_int(const int64_t* data, int64_t len);
int64_t ax_arr_sum_int(const int64_t* data, int64_t len);
/* float[] 聚合：求最小/最大/求和，空数组分别返回 0/0/0 */
double  ax_arr_min_float(const double* data, int64_t len);
double  ax_arr_max_float(const double* data, int64_t len);
double  ax_arr_sum_float(const double* data, int64_t len);

/* ---------------- csv 模块（对标 Go encoding/csv） ----------------
 * Reader/Writer 对标 Go io.Reader/io.Writer，在 axlang 中均为 File 句柄（ax_file*）。
 * ax_csv_read_all：读取整个 CSV 文件，返回 string[][]（ax_arr 的 ax_arr，内层元素为 ax_str）。
 * ax_csv_write：将 string[] 记录按逗号连接并写入一行，返回写入字节数。 */
ax_arr  ax_csv_read_all(ax_file* f);              /* 外层 ax_arr，每个元素为 ax_arr（内层 ax_str） */
int64_t ax_csv_write(ax_file* f, ax_arr record);  /* record 元素为 ax_str，返回写入字节数 */

/* ---------------- slices 模块（对标 Go slices） ---------------- */
/* 在 int[] 中查找 x：找到返回 1，否则 0 */
int     ax_slice_contains_int(const int64_t* data, int64_t len, int64_t x);
/* 在 string[] 中查找 x：找到返回 1，否则 0（按 ax_str_cmp 字节序比较） */
int     ax_slice_contains_string(const ax_str* data, int64_t len, ax_str x);
/* 在 int[] 中查找 x：返回下标，未找到返回 -1 */
int64_t ax_slice_index_int(const int64_t* data, int64_t len, int64_t x);
/* 在 string[] 中查找 x：返回下标，未找到返回 -1（按 ax_str_cmp 字节序比较） */
int64_t ax_slice_index_string(const ax_str* data, int64_t len, ax_str x);

/* ---------------- filepath 模块（对标 Go path/filepath） ---------------- */
/* 平台路径分隔符：Unix "/"，Windows "\\" */
#if defined(_WIN32)
#define AX_FILEPATH_SEP "\\"
#else
#define AX_FILEPATH_SEP "/"
#endif

/* 将多个路径元素用平台分隔符连接（按值传 ax_arr，函数内部取地址） */
ax_str  ax_filepath_join(ax_arr parts);    /* parts 元素为 ax_str，esz = sizeof(ax_str) */
/* 返回目录部分（去掉最后一个分隔符及其后的内容；无分隔符返回 "."） */
ax_str  ax_filepath_dir(ax_str path);
/* 返回最后一个分隔符后的内容（无分隔符返回原字符串） */
ax_str  ax_filepath_base(ax_str path);
/* 返回扩展名（含点，如 ".txt"；无扩展名或以分隔符结尾返回空串） */
ax_str  ax_filepath_ext(ax_str path);
/* 分割路径为 [dir, base] 数组（对标 Go filepath.Split） */
ax_arr  ax_filepath_split(ax_str path);
/* 路径规范化（去除 .、..、重复分隔符） */
ax_str  ax_filepath_clean(ax_str path);
/* 是否为绝对路径（Unix 以 / 开头，Windows 以 盘符: 或 \\ 开头） */
int     ax_filepath_is_abs(ax_str path);
/* 转为绝对路径（需当前工作目录，失败返回原路径） */
ax_str  ax_filepath_abs(ax_str path);

/* 计算从 basepath 到 targpath 的相对路径（对标 Go filepath.Rel，纯 C11） */
ax_str  ax_filepath_rel(ax_str basepath, ax_str targpath);

/* 解析符号链接，返回规范路径（对标 Go filepath.EvalSymlinks，C realpath）。
 * 递归解析路径中所有软链接组件；失败时返回原路径副本。 */
ax_str  ax_filepath_eval_symlinks(ax_str path);

/* 按模式匹配文件名，返回匹配的字符串数组（对标 Go filepath.Glob，C glob）。
 * 支持 * ? [...] 通配符；结果按字节序排序，不重复。 */
ax_arr  ax_filepath_glob(ax_str pattern);

/* 递归遍历目录树，返回目录下所有条目的完整路径数组（对标 Go filepath.Walk，C nftw）。
 * axlang 不支持闭包回调，故直接返回全部条目路径。 */
ax_arr  ax_filepath_walk(ax_str root);

int   ax_parse_i64(ax_str s, int64_t* out);
int   ax_parse_f64(ax_str s, double* out);
int   ax_parse_bool(ax_str s);          /* "true"/"1" → 1，"false"/"0" → 0，否则 0 */
int64_t str_to_i64(ax_str s);

/* strconv 进制解析/格式化（对标 Go strconv.ParseInt/FormatInt，标准 C11 实现）：
 * base 支持 2、8、10、16；base<=0 时按字符串前缀自动判断（0x=16, 0=8, 否则=10）。 */
int   ax_parse_int_base(ax_str s, int base);   /* 失败返回 0，不设置错误码（与 Atoi 保持一致） */
ax_str ax_str_of_int_base(int64_t v, int base); /* base<=0 时按 10 进制输出 */

/* strconv 无符号进制解析/格式化（对标 Go strconv.ParseUint/FormatUint，标准 C11 实现）：
 * axlang 无 uint 类型，故返回/接收 int（int64），值范围受 int64 限制；
 * base 支持 2、8、10、16；base<=0 时按字符串前缀自动判断。 */
int64_t ax_parse_uint_base(ax_str s, int base); /* 失败或超出 int64 范围返回 0 */
ax_str  ax_str_of_uint_base(int64_t v, int base); /* v 按无符号解释并格式化 */

/* strconv 字符串引用处理（对标 Go strconv.Quote/Unquote/CanBackquote，标准 C11 实现）：
 * Quote 返回双引号括起来的 Go 字符串字面量，使用 Go 转义序列；
 * Unquote 解释双引号括起来的 Go 字符串字面量，失败返回空串；
 * CanBackquote 报告字符串能否作为单行反引号字符串表示（不含除 tab 外的控制字符）。 */
int     ax_str_can_backquote(ax_str s);   /* 1=可作为反引号字符串 0=不可 */
ax_str  ax_str_quote(ax_str s);           /* 双引号括起来的 Go 字符串字面量 */
ax_str  ax_str_unquote(ax_str s);         /* 解释双引号字符串字面量，失败返回空串 */


/* ---------------- arena（区域分配器，规格书 8.4 / O-17…O-20） ----------------
 * 整块同生共死：adopt 只登记指针（所有权移交区域），free 一次性释放
 * 区域内全部对象与 arena 自身。ArenaRef<T> 在 C 层就是 T*。
 */
typedef struct ax_arena ax_arena;
ax_arena* ax_arena_create(void);
ax_arena* ax_arena_adopt(ax_arena* ar, void* p);
ax_arena* ax_arena_alloc(ax_arena* ar, int64_t size);
void      ax_arena_free(ax_arena* ar);
/* Per-container arena 原语（X-P1-1 深化）：在指定 arena 内分配容器缓冲区，
 * 由 arena_free 一次性回收。适合 slice/map 等容器按容器指定分配器。 */
ax_arena* ax_arena_arr_alloc(ax_arena* ar, int64_t n, int64_t esz);   /* 分配 n*esz 字节（8 字节对齐），返回缓冲区指针（ax 层见 Arena） */
void* ax_arena_map_entries_alloc(ax_arena* ar, int64_t cap);          /* 分配 map entries 缓冲区（无类型内存块） */
void* ax_arena_map_idx_alloc(ax_arena* ar, int64_t cap);              /* 分配 map 开放寻址 idx 缓冲区（int32 元素） */
void  ax_arena_map_put_arena(ax_arena* ar, void* m, const void* k, const void* v);

/* arena 版本的数组 push：扩容在 arena 内 bump 分配，旧缓冲区不 free（随 arena_free 一并回收）。
 * 适合 arena(ar){} 块内的动态数组扩容，避免每次扩容触碰 malloc/free。 */
static inline void ax_arr_push_arena(ax_arena* ar, ax_arr* a, const void* v, int64_t esz) {
    if (a->len >= a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        void* nd = ax_arena_alloc(ar, cap * esz);
        if (a->len > 0) memcpy(nd, a->data, (size_t)(a->len * esz));
        /* 不 ax_free(a->data)：arena 内的旧块由 arena_free 统一回收 */
        a->data = nd;
        a->cap = cap;
    }
    memcpy((uint8_t*)a->data + a->len * esz, v, (size_t)esz);
    a->len++;
}

/* arena 版本的数组 resize：扩容在 arena 内 bump 分配，旧缓冲区不 free（随 arena_free 一并回收）。
 * 不足时零初始化新增元素，超出时截断。 */
static inline void ax_arr_resize_arena(ax_arena* ar, ax_arr* a, int64_t n, int64_t esz) {
    if (n < 0) n = 0;
    if (n > a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        while (cap < n) cap *= 2;
        void* nd = ax_arena_alloc(ar, cap * esz);
        if (a->len > 0 && a->data != NULL) memcpy(nd, a->data, (size_t)(a->len * esz));
        /* 不 ax_free(a->data)：arena 内的旧块由 arena_free 统一回收 */
        a->data = nd;
        a->cap = cap;
    }
    if (n > a->len && a->data != NULL)
        memset((uint8_t*)a->data + a->len * esz, 0, (size_t)((n - a->len) * esz));
    a->len = n;
}

/* arena 版本的 ax_arr_from：在 arena 内分配并拷贝 src 的 n 个元素到 out。 */
static inline void ax_arr_from_arena(ax_arena* ar, void* out, const void* src, int64_t n, int64_t esz) {
    ax_arr* a = (ax_arr*)out;
    a->len = n;
    a->cap = n;
    if (n <= 0) { a->data = NULL; return; }
    a->data = ax_arena_alloc(ar, n * esz);
    memcpy(a->data, src, (size_t)(n * esz));
}

/* arena 版本的 ax_arr_of：在 arena 内创建包含 src 前 n 个元素的数组。 */
static inline ax_arr ax_arr_of_arena(ax_arena* ar, const void* src, int64_t n, int64_t esz) {
    ax_arr a;
    ax_arr_from_arena(ar, &a, src, n, esz);
    return a;
}

/* arena 版本的 ax_arr_insert：在索引 i 处插入元素 v，后续元素后移。
 * 扩容在 arena 内 bump 分配，旧缓冲区不 free（随 arena_free 一并回收）。 */
static inline void ax_arr_insert_arena(ax_arena* ar, ax_arr* a, int64_t i, const void* v, int64_t esz) {
    if (i < 0 || i > a->len) return;  /* 非法索引直接忽略，避免未定义行为 */
    if (a->len >= a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        void* nd = ax_arena_alloc(ar, cap * esz);
        if (a->len > 0) memcpy(nd, a->data, (size_t)(a->len * esz));
        /* 不 ax_free(a->data)：arena 内的旧块由 arena_free 统一回收 */
        a->data = nd;
        a->cap = cap;
    }
    if (i < a->len)
        memmove((uint8_t*)a->data + (i + 1) * esz,
                (uint8_t*)a->data + i * esz,
                (size_t)((a->len - i) * esz));
    memcpy((uint8_t*)a->data + i * esz, v, (size_t)esz);
    a->len++;
}

/* arena 版本的 ax_arr_merge：将 b 的所有元素追加到 a 末尾。
 * 扩容在 arena 内 bump 分配，旧缓冲区不 free（随 arena_free 一并回收）。 */
static inline void ax_arr_merge_arena(ax_arena* ar, ax_arr* a, const ax_arr* b, int64_t esz) {
    if (b->len <= 0) return;
    int64_t need = a->len + b->len;
    if (need > a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        while (cap < need) cap *= 2;
        void* nd = ax_arena_alloc(ar, cap * esz);
        if (a->len > 0 && a->data != NULL) memcpy(nd, a->data, (size_t)(a->len * esz));
        /* 不 ax_free(a->data)：arena 内的旧块由 arena_free 统一回收 */
        a->data = nd;
        a->cap = cap;
    }
    memcpy((uint8_t*)a->data + a->len * esz, b->data, (size_t)(b->len * esz));
    a->len = need;
}

/* arena 版本的 string split：结果数组在 arena 内 bump 分配，不触碰 malloc/free。
 * 元素 ax_str 仅为原字符串的视图，不单独分配。 */
ax_str* ax_str_split_arena(ax_arena* ar, ax_str s, ax_str sep, int64_t* n);
ax_str* ax_str_split_n_arena(ax_arena* ar, ax_str s, ax_str sep, int64_t n, int64_t* out_n);
ax_str* ax_str_split_after_arena(ax_arena* ar, ax_str s, ax_str sep, int64_t* n);

/* ---------------- arena 版本的字符串拼接/连接/替换/重复 ----------------
 * 结果缓冲区在 arena 内 bump 分配，不 ax_free（由 arena_free 一次性回收）。
 * 适合 arena(ar){} 块内的字符串操作，避免每次调用触碰 malloc/free，
 * 预期 10-30% 字符串拼接场景提升。 */
ax_str  ax_str_concat_arena(ax_arena* ar, ax_str a, ax_str b);
ax_str  ax_str_join_arena(ax_arena* ar, ax_str sep, ax_str* parts, int64_t n);
ax_str  ax_str_replace_arena(ax_arena* ar, ax_str s, ax_str old, ax_str new);
ax_str  ax_str_repeat_arena(ax_arena* ar, ax_str s, int64_t n);

/* ---------------- 并发（线程 + 阻塞队列）----------------
 * axlang 并发模型：显式线程 + 线程安全阻塞队列，线程间不共享可变对象，
 * 仅通过 queue 传递消息。避免 async/await 状态机和手动锁。
 */
typedef struct ax_thread ax_thread;
typedef struct ax_queue  ax_queue;

/* 启动并发执行体：func 会在新线程中执行，arg 作为唯一实参。返回线程句柄。 */
typedef void (*ax_thread_fn)(void*);
ax_thread* ax_thread_create(ax_thread_fn func, void* arg);
/* 等待线程结束（阻塞）。 */
void       ax_thread_join(ax_thread* t);
/* ref 语义 join：结束后 *t=NULL，重复 join 安全 no-op。 */
void       ax_thread_join_ref(ax_thread** t);

/* 创建元素大小为 elem_size 的有界阻塞队列（内部固定 256 槽）。 */
ax_queue*  ax_queue_create(int64_t elem_size);
/* 推入元素：队列满时阻塞，直到有空位。 */
void       ax_queue_push(ax_queue* q, const void* data);
/* 弹出元素：队列空且未关闭时阻塞；成功返回 0，队列已关闭且为空返回 1。 */
int        ax_queue_pop(ax_queue* q, void* out);
/* 非阻塞弹出：队列有数据返回 0 并写出，队列为空（无论是否已关闭）立即返回 1，不阻塞。 */
int        ax_queue_try_pop(ax_queue* q, void* out);
/* 关闭队列：后续 pop 在队列耗尽后返回 1，作为结束信号。 */
void       ax_queue_close(ax_queue* q);
/* ref 语义关闭：关闭后 *q=NULL，double close 安全 no-op。 */
void       ax_queue_close_ref(ax_queue** q);

/* ---------------- sync 模块（对标 Go sync，P2） ----------------
 * 基于平台原语：Windows CRITICAL_SECTION / SRWLOCK / CONDITION_VARIABLE，
 * 非 Windows pthread_mutex / pthread_rwlock / pthread_cond。
 * axlang 尚无闭包/函数值，Once.Do 的回调由上层在 C 层之外处理，
 * 这里仅提供原语绑定。 */

/* 互斥锁（不可重入）：Lock/Unlock。 */
typedef struct {
#ifdef _WIN32
    CRITICAL_SECTION cs;
#elif defined(AX_FREESTANDING)
    int64_t bm_reserved[2]; /* 裸机占位：无 OS 锁原语，操作函数在链接层为桩（调用即 trap） */
#else
    pthread_mutex_t mu;
#endif
    int initialized;  /* 懒初始化标志：零值结构体不能直接加锁，首次锁定时平台初始化 */
} ax_mutex;
void ax_mutex_lock(ax_mutex* m);
void ax_mutex_unlock(ax_mutex* m);

/* 读写锁：Lock/Unlock（写），RLock/Runlock（读）。 */
typedef struct {
#ifdef _WIN32
    SRWLOCK srw;
#elif defined(AX_FREESTANDING)
    int64_t bm_reserved[2]; /* 裸机占位（同 ax_mutex） */
#else
    pthread_rwlock_t rw;
#endif
    int initialized;  /* 懒初始化标志：pthread_rwlock 零值不可直接用，首次锁定时初始化 */
} ax_rwmutex;
void ax_rwmutex_lock(ax_rwmutex* rw);
void ax_rwmutex_unlock(ax_rwmutex* rw);
void ax_rwmutex_rlock(ax_rwmutex* rw);
void ax_rwmutex_runlock(ax_rwmutex* rw);

/* 等待组：Add(delta)/Done()/Wait()。 */
typedef struct {
#ifdef _WIN32
    CRITICAL_SECTION cs;
    CONDITION_VARIABLE cv;
#elif defined(AX_FREESTANDING)
    int64_t bm_reserved[3]; /* 裸机占位（同 ax_mutex） */
#else
    pthread_mutex_t mu;
    pthread_cond_t cv;
#endif
    int64_t counter;
    int initialized;  /* 懒初始化标志：零值结构体不能直接用，首次操作时平台初始化 */
} ax_waitgroup;
void ax_waitgroup_add(ax_waitgroup* wg, int64_t delta);
void ax_waitgroup_done(ax_waitgroup* wg);
void ax_waitgroup_wait(ax_waitgroup* wg);

/* Once：Do() 保证初始化逻辑仅执行一次。done 标志由 axlang 上层串行化访问，
 * C 层仅提供原语绑定（无闭包时无回调可传）。 */
typedef struct {
#ifdef _WIN32
    INIT_ONCE io;
#elif defined(AX_FREESTANDING)
    int64_t bm_reserved[2]; /* 裸机占位（同 ax_mutex） */
#else
    pthread_once_t once;
#endif
    int64_t done;
} ax_once;
void ax_once_do(ax_once* o);

/* 计数信号量（P1-3）：Init(n)/Acquire/TryAcquire/Release。
 * 与 Mutex 相同采用懒初始化：Init 显式设置初值并置 initialized；
 * 未 Init 即 Acquire 时以 initial_count（默认 0）懒初始化。 */
typedef struct {
#ifdef _WIN32
    HANDLE sem;
#elif defined(AX_FREESTANDING)
    int64_t bm_reserved[2]; /* 裸机占位（同 ax_mutex） */
#else
    sem_t sem;
#endif
    int64_t initial_count;  /* Init 传入的初值，未 Init 时为 0（懒初始化用） */
    int initialized;        /* 懒初始化标志：零值结构体不能直接用，Init 或首次操作时初始化 */
} ax_semaphore;
void ax_semaphore_init(ax_semaphore* s, int64_t initial_count);
void ax_semaphore_acquire(ax_semaphore* s);
int  ax_semaphore_try_acquire(ax_semaphore* s);  /* 1=获取成功 0=计数为 0 立即失败 */
void ax_semaphore_release(ax_semaphore* s);

/* 通道（P2-1，对标 Go chan）：容量固定的环形缓冲，元素为 int64。
 * cap=0 为 rendezvous 无缓冲通道（发送阻塞到接收方取走）。
 * Init 显式设置容量并分配缓冲；未 Init 即操作时按容量 0（无缓冲）懒初始化。
 * 元素类型限定标量（int/bool/enum）；string/对象的生命周期由用户管理。
 * Receive 在已关闭且为空时返回 0（零值），关闭状态用 ax_channel_closed 查询。 */
typedef struct {
#ifdef _WIN32
    CRITICAL_SECTION cs;
    CONDITION_VARIABLE cv_not_full;
    CONDITION_VARIABLE cv_not_empty;
#elif defined(AX_FREESTANDING)
    int64_t bm_reserved[4]; /* 裸机占位（同 ax_mutex） */
#else
    pthread_mutex_t mu;
    pthread_cond_t  cv_not_full;
    pthread_cond_t  cv_not_empty;
#endif
    int64_t* buf;      /* 环形缓冲（ax_alloc 分配；cap_actual = cap>0 ? cap : 1） */
    int64_t cap;       /* 声明容量（0 = 无缓冲） */
    int64_t head;      /* 出队下标 */
    int64_t count;     /* 当前元素数 */
    int closed;
    int initialized;
} ax_channel;
void    ax_channel_init(ax_channel* ch, int64_t cap);
void    ax_channel_destroy(ax_channel* ch);                /* 释放缓冲与平台原语（无并发使用方时调用） */
int     ax_channel_send(ax_channel* ch, int64_t v);        /* 阻塞（满时）；已关闭返回 0 */
int     ax_channel_try_send(ax_channel* ch, int64_t v);    /* 满/已关闭立即返回 0 */
int64_t ax_channel_receive(ax_channel* ch);                /* 阻塞（空时）；已关闭且空返回 0 */
int     ax_channel_try_receive(ax_channel* ch, int64_t* out); /* 空（无论是否关闭）立即返回 0 */
void    ax_channel_close(ax_channel* ch);
int     ax_channel_closed(ax_channel* ch);
int64_t ax_channel_len(ax_channel* ch);
int64_t ax_channel_cap(ax_channel* ch);

/* 通道多路复用（对标 Go select，P2）：
 * sels[i] 为第 i 个分支：ch 指向通道，is_send 为 1 表示发送 val，0 表示接收
 * 并把结果写入 out（out 为接收分支的 int64_t* 存储）。非阻塞遍历所有分支，
 * 就绪则随机选一个并执行，返回其下标；无就绪且 blocking 则轮询阻塞直至有
 * 分支就绪；无就绪且 !blocking 返回 -1（由上层执行 default）。
 * 多个就绪时随机选一，实现与 Go select 的随机性语义。
 */
typedef struct {
    ax_channel* ch;   /* 通道 */
    int64_t   val;    /* 发送值（is_send=1 时用） */
    int64_t*  out;    /* 接收输出指针（is_send=0 时写入） */
    int       is_send;/* 1=发送 0=接收 */
} ax_channel_sel;
int ax_channel_select(ax_channel_sel* sels, int n, int blocking);

/* 栈溢出检测（P2-2）：main/线程入口记录本线程栈基准地址，用户函数 prologue
 * 用本函数局部变量地址近似当前栈位置，使用量超限返回 1。基准存 _Thread_local，
 * 子线程由 ax_thread_proc trampoline 自动重置。ax_stack_limit_bytes 为 0 时
 * 使用默认 1 MiB。检测未启用（未 init 基准）时 ax_stack_exceeded 恒返回 0。 */
void ax_stack_thread_enter(void);  /* 线程入口（ax_thread_proc trampoline）调用：重置本线程栈基准 */
void ax_stack_check_init(volatile void* anchor, int64_t limit_bytes);
int  ax_stack_exceeded(volatile void* anchor);
/* 用户函数 prologue 统一入口（P2-2，--stack-check 插桩生成）：
 * 本线程基准未设置时懒初始化（首个插桩函数成为锚点，子线程由
 * ax_thread_proc 重置后同样生效）；已设置则检查使用量，超限 trap R_STACK_OVERFLOW。 */
void ax_stack_check_point(volatile void* anchor, int64_t limit_bytes);

/* ---------------- sync/atomic 模块（对标 Go sync/atomic，P2） ----------------
 * 原子整数操作，基于标准 C11 <stdatomic.h>（axrt.c 内部包含）。
 * addr 在 axlang 层传 *int 变量的地址，C 层形参为 volatile int64_t*，
 * 内部经标准 C11 atomic_* 操作。 */
int64_t ax_atomic_add_int(volatile int64_t* addr, int64_t delta);
int64_t ax_atomic_load_int(volatile int64_t* addr);
void    ax_atomic_store_int(volatile int64_t* addr, int64_t val);
int     ax_atomic_compare_and_swap_int(volatile int64_t* addr, int64_t old, int64_t new);

/* ax_std_atomic_*：ax 编译器 codegen 的 module_call 入口（void* 兼容 axc_stdlib.h 声明） */
int64_t ax_std_atomic_add_int(void* addr, int64_t delta);
int64_t ax_std_atomic_load_int(void* addr);
void    ax_std_atomic_store_int(void* addr, int64_t val);
int     ax_std_atomic_compare_and_swap_int(void* addr, int64_t old, int64_t new);

/* ---------------- 内存序扩展（A6，C11 memory_order 枚举值作 order 参数） ----------------
 * 0=relaxed 2=acquire 3=release 4=acq_rel 5=seq_cst（1=consume 不对外提供）。
 * 实现（axrt_atomic.c）全部使用 stdatomic.h explicit 系列——纯 C11 标准。
 * 非法 order 归一化为 seq_cst；store 的 acquire/acq_rel 归一化为 seq_cst；
 * CAS 失败序按 C11 规则降级（不得强于成功序，不得为 release/acq_rel）。 */
int64_t ax_atomic_add_ord_int(volatile int64_t* addr, int64_t delta, int order);
int64_t ax_atomic_load_ord_int(volatile int64_t* addr, int order);
void    ax_atomic_store_ord_int(volatile int64_t* addr, int64_t val, int order);
int     ax_atomic_compare_and_swap_ord_int(volatile int64_t* addr, int64_t old, int64_t new, int order);

int64_t ax_std_atomic_add_ord_int(void* addr, int64_t delta, int order);
int64_t ax_std_atomic_load_ord_int(void* addr, int order);
void    ax_std_atomic_store_ord_int(void* addr, int64_t val, int order);
int     ax_std_atomic_compare_and_swap_ord_int(void* addr, int64_t old, int64_t new, int order);

/* ---------------- slices 模块扩展（对标 Go slices，ax_arr 形式） ---------------- */
/* 在 int[] 中判断是否包含 x：1=包含 0=不包含 */
int     ax_std_slice_contains_int(ax_arr s, int64_t x);
/* 在 string[] 中判断是否包含 x：1=包含 0=不包含 */
int     ax_std_slice_contains_string(ax_arr s, ax_str x);
/* 在 int[] 中查找 x 的下标：找到返回下标，未找到返回 -1 */
int64_t ax_std_slice_index_int(ax_arr s, int64_t x);
/* 在 string[] 中查找 x 的下标：找到返回下标，未找到返回 -1 */
int64_t ax_std_slice_index_string(ax_arr s, ax_str x);
/* 原地反转数组（对标 slices.Reverse）。int[] 与 string[] 分别有独立入口，C 内部硬编码 esz，ax 层无需传入。s 必须是左值 */
void    ax_std_slice_reverse_int(ax_arr* s);
void    ax_std_slice_reverse_str(ax_arr* s);
/* 返回数组的独立副本（对标 slices.Clone） */
ax_arr  ax_std_slice_clone_int(ax_arr s);
ax_arr  ax_std_slice_clone_str(ax_arr s);
/* 将所有元素设为指定值 v（对标 slices.Fill） */
void    ax_std_slice_fill_int(ax_arr* s, int64_t v);
void    ax_std_slice_fill_str(ax_arr* s, ax_str v);
/* 在索引 i 处插入元素 v，后续元素后移（对标 slices.Insert） */
void    ax_std_slice_insert_int(ax_arr* s, int64_t i, int64_t v);
void    ax_std_slice_insert_str(ax_arr* s, int64_t i, ax_str v);
/* 删除索引 [i, j) 范围的元素 */
void    ax_std_slice_delete_range_int(ax_arr* s, int64_t i, int64_t j);
void    ax_std_slice_delete_range_str(ax_arr* s, int64_t i, int64_t j);
/* int[] 聚合：求最小/最大/求和，空数组返回 0/0/0 */
int64_t ax_std_slice_min_int(ax_arr s);
int64_t ax_std_slice_max_int(ax_arr s);
int64_t ax_std_slice_sum_int(ax_arr s);
/* float[] 聚合：求最小/最大/求和，空数组返回 0/0/0 */
double  ax_std_slice_min_float(ax_arr s);
double  ax_std_slice_max_float(ax_arr s);
double  ax_std_slice_sum_float(ax_arr s);

/* ---------------- base64 模块（对标 Go encoding/base64，标准 C11 实现） ---------------- */
/* Base64 标准编码（RFC 4648，无换行）：输入原始字节，输出 Base64 字符串 */
ax_str  ax_base64_encode(ax_arr input);
/* Base64 标准解码：输入 Base64 字符串，输出原始字节；失败返回空数组 */
ax_arr  ax_base64_decode(ax_str input);

/* ---------------- hex 模块（对标 Go encoding/hex，标准 C11 实现） ---------------- */
/* Hex 编码（小写）：输入原始字节，输出十六进制字符串 */
ax_str  ax_hex_encode(ax_arr input);
/* Hex 解码：输入十六进制字符串，输出原始字节；失败返回空数组 */
ax_arr  ax_hex_decode(ax_str input);

/* ---------------- crypto/md5 模块（对标 Go crypto/md5，RFC 1321，标准 C11 实现） ---------------- */
/* MD5 哈希：输入数据，返回 16 字节摘要（ax_arr，元素为 uint8_t） */
ax_arr  ax_md5_sum(ax_arr data);

/* ---------------- crypto/sha1 模块（对标 Go crypto/sha1，RFC 3174，标准 C11 实现） ---------------- */
/* SHA1 哈希：输入数据，返回 20 字节摘要（ax_arr，元素为 uint8_t） */
ax_arr  ax_sha1_sum(ax_arr data);

/* ---------------- crypto/sha256 模块（对标 Go crypto/sha256，FIPS 180-4，标准 C11 实现） ---------------- */
/* SHA256 哈希：输入数据，返回 32 字节摘要（ax_arr，元素为 uint8_t） */
ax_arr  ax_sha256_sum(ax_arr data);

/* ---------------- crypto/sha512 模块（对标 Go crypto/sha512，FIPS 180-4，标准 C11 实现） ---------------- */
/* SHA512 哈希：输入数据，返回 64 字节摘要（ax_arr，元素为 uint8_t） */
ax_arr  ax_sha512_sum(ax_arr data);
/* SHA512 字符串摘要：输入字符串，返回 64 字节摘要（ax_arr，元素为 uint8_t） */
ax_arr  ax_sha512_sum_string(ax_str s);
/* SHA512 文件摘要：读取文件全部内容，返回 64 字节摘要（ax_arr，元素为 uint8_t） */
ax_arr  ax_sha512_sum_file(ax_str path);

/* ---------------- crypto/rand 模块（对标 Go crypto/rand，标准 C11 实现） ---------------- */
/* 生成 n 个加密安全随机字节，返回 ax_arr（元素为 uint8_t） */
ax_arr  ax_std_rand_bytes(int64_t n);
/* 生成 [0, n) 范围内的加密安全随机整数；n<=0 时返回 0 */
int64_t ax_std_rand_int(int64_t n);
/* 将加密安全随机字节读入缓冲区 buf，返回实际读取的字节数 */
int     ax_std_rand_read(ax_arr buf);

/* ---------------- env 模块（对标 Go os 环境变量增值功能，标准 C11 实现） ---------------- */
/* 展开字符串中的环境变量引用（$VAR 或 ${VAR}，对标 Go os.ExpandEnv，
 * 未设置的变量展开为空字符串） */
ax_str  ax_env_expand(ax_str s);
/* 清除所有环境变量（对标 Go os.Clearenv）：0=成功，非 0=失败 */
int     ax_env_clearenv(void);
/* 判断环境变量是否存在：1=存在 0=不存在 */
int     ax_env_exists(ax_str key);
/* 返回所有环境变量 "KEY=VALUE" 数组（对标 Go os.Environ，ax_arr 元素为 ax_str） */
ax_arr  ax_env_all(void);

/* ---------------- os.exec 模块（对标 Go os/exec，标准 C11 system/popen 实现） ----------------
 * ax_os_exec_command：创建外部命令句柄，返回索引（int）；
 * ax_os_exec_run：运行命令，不捕获输出，返回退出码；
 * ax_os_exec_output：运行命令，捕获标准输出，返回字符串。
 * 命令句柄为全局命令表索引（最大 64 个并发命令）。
 */
int     ax_os_exec_command(ax_str name, ax_arr args);
int     ax_os_exec_run(int cmd);
ax_str  ax_os_exec_output(int cmd);


/* ---------------- net/socket 模块（对标 Go net，标准 C11 Socket 实现） ----------------
 * Socket 类型在 ax 层映射为 int64_t（底层 fd / SOCKET）。
 * connect/send/recv 失败返回 -1；recv 连接关闭返回 0；close 成功返回 0 失败返回 1。
 * ax_net_socket_recv 通过 ax_alloc 分配接收缓冲区，调用者用 ax_free 释放。
 */
int64_t ax_net_socket_connect(ax_str host, int64_t port, int64_t timeout_ms);
int64_t ax_net_socket_send(int64_t sock, ax_str data);
int64_t ax_net_socket_recv(int64_t sock, ax_str* out_buf, int64_t max_len, int64_t timeout_ms);
int64_t ax_net_socket_close(int64_t sock);

/* ---------------- net/tls 模块（对标 Go crypto/tls，基于 OpenSSL SSL） ----------------
 * TLS 客户端原语。句柄在 ax 层映射为 int64_t（SSL_CTX* / SSL*）。
 * 若系统未安装 OpenSSL（HAVE_OPENSSL 未定义），全部走 stub：ctx 返回 -1，
 * connect 返回 -1，send/recv 返回 -1/0，close 为空操作。
 * 所有 ax_str 缓冲区由 ax_alloc 分配，ax_recv 的 out_buf 需调用者 ax_str_free。
 */
int64_t ax_tls_ctx_new(int64_t verifyPeer);         /* 创建 SSL_CTX，返回句柄；失败 -1 */
int   ax_tls_ctx_set_ca_file(int64_t ctx, ax_str caFile); /* 设置 CA 证书文件；0=成功 -1=失败 */
void  ax_tls_ctx_free(int64_t ctx);                  /* 释放 SSL_CTX */
int64_t ax_tls_connect(int64_t ctx, ax_str host, int64_t port, int64_t timeout_ms); /* TCP+TLS 握手，返回 SSL* 句柄；失败 -1 */
int64_t ax_tls_send(int64_t ssl, ax_str data);       /* 发送，返回已发送字节数；失败 -1 */
int64_t ax_tls_recv(int64_t ssl, ax_str* out_buf, int64_t max_len, int64_t timeout_ms); /* 接收，返回已接收字节数；关闭返回 0；失败 -1 */
void  ax_tls_close(int64_t ssl);                     /* 关闭 SSL + 底层 socket，释放句柄 */

/* ---------------- db/sqlite 模块（对标 Go database/sql + SQLite 驱动，基于 libsqlite3） ----------------
 * SQLite 客户端原语。句柄在 ax 层映射为 int64_t（sqlite3* / sqlite3_stmt*）。
 * 步进返回码：SQLITE_ROW=100，SQLITE_DONE=101，错误为负值。
 * 若系统未安装 SQLite 开发库（HAVE_SQLITE3 未定义），全部走 stub：open 返回 -1，
 * prepare 返回 -1，step 返回 -1，close 为空操作。
 * 所有 ax_str 缓冲区由 ax_alloc 分配，column_text 返回的 ax_str 需调用者 ax_str_free。
 */
int64_t ax_sqlite_open(ax_str dbPath);               /* 打开数据库文件，返回 db 句柄；失败 -1 */
int   ax_sqlite_exec(int64_t db, ax_str sql);        /* 执行 SQL（无结果集），0=成功，非 0=失败 */
int64_t ax_sqlite_prepare(int64_t db, ax_str sql);   /* 准备语句，返回 stmt 句柄；失败 -1 */
int   ax_sqlite_bind_text(int64_t stmt, int64_t idx, ax_str text); /* 绑定文本参数（idx 从 1 开始），0=成功 */
int   ax_sqlite_bind_int(int64_t stmt, int64_t idx, int64_t val);  /* 绑定整数参数（idx 从 1 开始），0=成功 */
int   ax_sqlite_step(int64_t stmt);                  /* 执行一步，返回 100=ROW / 101=DONE / 负值=错误 */
ax_str ax_sqlite_column_text(int64_t stmt, int64_t col); /* 获取列文本（需 ax_str_free 释放） */
int64_t ax_sqlite_column_int(int64_t stmt, int64_t col);   /* 获取列整数 */
int64_t ax_sqlite_column_count(int64_t stmt);        /* 获取结果集列数 */
int   ax_sqlite_finalize(int64_t stmt);              /* 最终化语句，0=成功 */
int   ax_sqlite_close(int64_t db);                   /* 关闭数据库，0=成功 */

/* ---------------- P6 异步编程：Future / await 运行时原语 ----------------
 * ax_future_t：异步计算句柄，内部包含用户数据区（由 ax_future_create 指定大小）
 * 以及完成标志与结果存储。所有函数线程安全。
 *
 * 典型用法（codegen 生成）：
 *   ax_future_t* fut = ax_future_create(sizeof(MyFrame));
 *   MyFrame* f = (MyFrame*)fut->data;
 *   f->stage = 0; ...  async_fn_resume(fut);   // 首次运行
 *   // await 处：
 *   if (!ax_future_is_done(child)) { f->stage = N; return; }  // 挂起
 *   T val; ax_future_result(child, &val);                    // 取结果
 *   ax_future_complete(fut, &result, sizeof(result));        // 完成
 */
typedef struct ax_future ax_future;

struct ax_future {
    _Atomic int   done;       /* 0 = 未完成，1 = 已完成 */
    int64_t       data_size;  /* 用户数据区大小（frame 结构体总大小） */
    int64_t       result_size;/* 实际存储在 data 区的结果字节数 */
    void       (*resume)(ax_future*); /* 协程恢复函数，由调度器调用以继续执行 */
    uint8_t       data[];     /* 柔性数组：用户自定义帧数据（frame 结构体） */
};

ax_future* ax_future_create(int64_t data_size);            /* 创建 future，分配 data_size 字节用户数据区 */
void       ax_future_set_resume(ax_future* f, void (*resume)(ax_future*)); /* 设置协程恢复函数 */
int        ax_future_is_done(ax_future* f);                /* 查询是否完成（1=完成，0=未完成） */
void       ax_future_complete(ax_future* f, const void* result, int64_t result_size); /* 标记完成并存储结果 */
void       ax_future_result(ax_future* f, void* out);      /* 获取结果，阻塞等待直至完成 */
void       ax_future_result_int(ax_future* f, int64_t* out); /* 获取 int64_t 结果，阻塞等待直至完成 */
void       ax_await(ax_future** f);                        /* await 原语：阻塞等待 future 完成（非 async 上下文） */
void       ax_sched_yield(ax_future* f);                   /* 将当前 future 让渡到调度器就绪队列（async 上下文挂起用） */
void       ax_sched_run(void);                             /* 协程调度器主循环：从就绪队列恢复 future */
void       ax_future_destroy(ax_future* f);                /* 销毁 future（释放用户数据区与句柄） */

/* 日志原语：恐慌（对标 log.ax 的 panic/panicf，打印后调用 abort() 终止程序） */
void       ax_log_panic(ax_str s);                         /* 输出恐慌日志后 abort() */
void       ax_log_panicf(ax_str format, ax_str s);         /* 格式化输出恐慌日志后 abort() */

#ifdef __cplusplus
}
#endif
#endif /* AXRT_H */
