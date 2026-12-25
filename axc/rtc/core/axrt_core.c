/* axrt_core.c -- axlang 运行时模块 */
#include "axrt.h"
#include "axrt_internal.h"
#include <stdarg.h>   /* va_list/va_start：ax_trap 格式化 detail 所需（newlib 的 stdio.h 不带 va_list） */
#if !defined(AX_FREESTANDING)
#include <locale.h>
#endif
#include <string.h>   /* memcpy：math.big 大数运算所需，标准 C11 */
#if defined(_WIN32)
#include <windows.h>   /* CaptureStackBackTrace：泄漏调用栈回溯 */
#include <ws2tcpip.h> /* getaddrinfo / addrinfo / freeaddrinfo：net.HTTP 实现所需 */
#endif

#if !defined(_WIN32) && !defined(AX_FREESTANDING)
#include <sys/wait.h>   /* WIFEXITED / WEXITSTATUS */
#include <sys/socket.h> /* net.HTTP POSIX 实现：socket/connect/send/recv */
#include <sys/select.h>
#include <netdb.h>      /* getaddrinfo / freeaddrinfo / struct addrinfo */
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <arpa/inet.h>
#include <unistd.h>
#include <fcntl.h>
#include <errno.h>
/* Winsock 习惯用法兼容层：POSIX 下 SOCKET 即 int，closesocket 即 close */
typedef int SOCKET;
#define INVALID_SOCKET (-1)
#define SOCKET_ERROR (-1)
#define closesocket(s) close(s)
#endif


ax_i128 i128_make(int64_t hi, uint64_t lo) {
    ax_i128 r; r.hi = hi; r.lo = lo; return r;
}


ax_i128 i128_from_i64(int64_t v) {
    if (v >= 0) return i128_make(0, (uint64_t)v);
    return i128_make(-1, (uint64_t)v);
}


int i128_to_i64(ax_i128 v, int64_t* out) {
    if (v.hi == 0) {
        if (v.lo <= (uint64_t)INT64_MAX) { *out = (int64_t)v.lo; return 1; }
        return 0;
    }
    if (v.hi == -1 && v.lo >= AX_I64_HIGH_BIT) {
        *out = (int64_t)(v.lo | AX_I64_HIGH_BIT);
        return 1;
    }
    return 0;
}


int i128_cmp(ax_i128 a, ax_i128 b) {
    if (a.hi != b.hi) return a.hi < b.hi ? -1 : 1;
    if (a.lo < b.lo) return -1;
    if (a.lo > b.lo) return 1;
    return 0;
}


ax_i128 i128_neg(ax_i128 v) {
    uint64_t lo_inv = ~v.lo;
    int64_t  hi_inv = ~v.hi;
    uint64_t lo_new = lo_inv + 1;
    int64_t  hi_new = hi_inv + (lo_new == 0 ? 1 : 0);
    return i128_make(hi_new, lo_new);
}


ax_i128 i128_abs(ax_i128 v) {
    if (v.hi < 0) return i128_neg(v);
    return v;
}


int i128_add(ax_i128 a, ax_i128 b, ax_i128* out) {
    uint64_t alo = a.lo, blo = b.lo;
    uint64_t lores = alo + blo;
    int carry = lores < alo ? 1 : 0;

    uint64_t ahi = (uint64_t)a.hi, bhi = (uint64_t)b.hi;
    uint64_t hires = ahi + bhi + (uint64_t)carry;

    int a_neg = a.hi < 0;
    int b_neg = b.hi < 0;
    int res_neg = (int64_t)hires < 0;
    int ovf = (a_neg == b_neg) && (res_neg != a_neg);

    *out = i128_make((int64_t)hires, lores);
    return ovf;
}


int i128_sub(ax_i128 a, ax_i128 b, ax_i128* out) {
    uint64_t alo = a.lo, blo = b.lo;
    uint64_t lores = alo - blo;
    int borrow = lores > alo ? 1 : 0;

    uint64_t ahi = (uint64_t)a.hi, bhi = (uint64_t)b.hi;
    uint64_t hires = ahi - bhi - (uint64_t)borrow;

    int a_neg = a.hi < 0;
    int b_neg = b.hi < 0;
    int res_neg = (int64_t)hires < 0;
    int ovf = (a_neg != b_neg) && (res_neg == b_neg);

    *out = i128_make((int64_t)hires, lores);
    return ovf;
}

void u128_mul64(uint64_t a, uint64_t b, uint64_t* hi, uint64_t* lo) {
    uint64_t a0 = a & 0xFFFFFFFFu, a1 = a >> 32;
    uint64_t b0 = b & 0xFFFFFFFFu, b1 = b >> 32;
    uint64_t p0 = a0 * b0;
    uint64_t p1 = a1 * b0;
    uint64_t p2 = a0 * b1;
    uint64_t p3 = a1 * b1;
    uint64_t mid = (p0 >> 32) + (p1 & 0xFFFFFFFFu) + (p2 & 0xFFFFFFFFu);
    *lo = p0 + (mid << 32);
    uint64_t c = (mid >> 32) + (p1 >> 32) + (p2 >> 32) + p3;
    if (*lo < p0) c++;
    *hi = c;
}


int i128_mul(ax_i128 a, ax_i128 b, ax_i128* out) {
    int a_neg = a.hi < 0;
    int b_neg = b.hi < 0;
    ax_i128 aa = a_neg ? i128_neg(a) : a;
    ax_i128 bb = b_neg ? i128_neg(b) : b;

    uint64_t a_hi = (uint64_t)aa.hi, a_lo = aa.lo;
    uint64_t b_hi = (uint64_t)bb.hi, b_lo = bb.lo;

    uint64_t p0_hi, p0_lo, p1_hi, p1_lo, p2_hi, p2_lo, p3_hi, p3_lo;
    u128_mul64(a_lo, b_lo, &p0_hi, &p0_lo);
    u128_mul64(a_hi, b_lo, &p1_hi, &p1_lo);
    u128_mul64(a_lo, b_hi, &p2_hi, &p2_lo);
    u128_mul64(a_hi, b_hi, &p3_hi, &p3_lo);

    uint64_t r_lo = p0_lo;
    uint64_t r_m1 = p0_hi + p1_lo + p2_lo;
    int c1 = (r_m1 < p0_hi) || ((r_m1 == p0_hi) && ((p1_lo < p0_hi) || (p2_lo < p0_hi)));
    uint64_t r_m2 = p1_hi + p2_hi + p3_lo + (uint64_t)c1;
    int c2 = (r_m2 < p1_hi) || ((r_m2 == p1_hi) && ((p2_hi < p1_hi) || (p3_lo < p1_hi)));
    uint64_t r_hi = p3_hi + (uint64_t)c2;

    int res_neg = a_neg != b_neg;
    int ovf = 0;
    if (res_neg) {
        if (r_hi != 0xFFFFFFFFFFFFFFFFu) ovf = 1;
    } else {
        if (r_hi != 0) ovf = 1;
    }

    ax_i128 res = i128_make((int64_t)r_hi, r_lo);
    if (res_neg) res = i128_neg(res);
    *out = res;
    return ovf;
}


ax_i128 i128_pow10(int n) {
    ax_i128 r = i128_from_i64(1);
    for (int i = 0; i < n; i++) {
        ax_i128 t;
        if (i128_mul(r, i128_from_i64(10), &t)) break;
        r = t;
    }
    return r;
}

/* 128 位有符号除法：num / den -> 商、余数（den != 0，商向零截断） */

/* 128 位有符号除法：num / den -> 商、余数（den != 0，商向零截断） */
void i128_divmod(ax_i128 num, ax_i128 den, ax_i128* q, ax_i128* r) {
    int neg = (num.hi < 0) != (den.hi < 0);
    ax_i128 n = i128_abs(num);
    ax_i128 d = i128_abs(den);
    ax_i128 quotient = i128_from_i64(0);
    ax_i128 remainder = i128_from_i64(0);
    for (int i = 127; i >= 0; i--) {
        /* 恢复除法：商先左移一位（乘 2），余数也先左移一位并加入当前位 */
        ax_i128 q2;
        if (i128_add(quotient, quotient, &q2)) q2 = quotient;
        quotient = q2;

        ax_i128 doubled;
        if (i128_add(remainder, remainder, &doubled)) doubled = remainder;
        int bit;
        if (i < 64) bit = (int)((n.lo >> i) & 1u);
        else        bit = (int)((n.hi >> (i - 64)) & 1);
        if (bit) {
            ax_i128 tmp;
            if (i128_add(doubled, i128_from_i64(1), &tmp)) tmp = doubled;
            doubled = tmp;
        }
        if (i128_cmp(doubled, d) >= 0) {
            ax_i128 subed;
            if (i128_sub(doubled, d, &subed)) subed = doubled;
            remainder = subed;
            ax_i128 one = i128_from_i64(1);
            if (i128_add(quotient, one, &q2)) q2 = quotient;
            quotient = q2;
        } else {
            remainder = doubled;
        }
    }
    if (neg) quotient = i128_neg(quotient);
    if (num.hi < 0) remainder = i128_neg(remainder);
    *q = quotient;
    *r = remainder;
}


ax_i128 i128_gcd(ax_i128 a, ax_i128 b) {
    a = i128_abs(a); b = i128_abs(b);
    while (i128_cmp(b, i128_from_i64(0)) != 0) {
        ax_i128 q, r;
        i128_divmod(a, b, &q, &r);
        a = b;
        b = r;
    }
    return a;
}

/* ================================================================ 崩溃 */
static const char* trap_name(int code) {
    switch (code) {
    case R_INDEX:    return "index-out-of-range";
    case R_DIVZERO:  return "divide-by-zero";
    case R_INEXACT:  return "inexact-division";
    case R_OVERFLOW: return "overflow";
    case R_SHIFT:    return "shift-out-of-range";
    case R_FLOAT:    return "float-not-finite";
    case R_CONVERT:  return "bad-conversion";
    case R_PANIC:    return "panic";
    case R_STACK_OVERFLOW: return "stack-overflow";
    case R_OOM:           return "out-of-memory";
    case R_NULL_DEREF:    return "null-dereference";
    case R_USE_AFTER_FREE:return "use-after-free";
    case R_DOUBLE_FREE:   return "double-free";
    case R_BORROW_ACTIVE: return "borrow-active";
    default:              return "trap";
    }
}

_Noreturn void ax_trap(int code, const char* file, int line, int col,
                       const char* fmt, ...) {
    char detail[1024];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(detail, sizeof detail, fmt, ap);
    va_end(ap);
    fprintf(stderr, "axlang: runtime trap [R%d] %s\n", code, trap_name(code));
    fprintf(stderr, "  at %s:%d:%d\n", file ? file : "<unknown>", line, col);
    fprintf(stderr, "  detail: %s\n", detail);
    fflush(stderr);
    exit(2);
}

_Noreturn void ax_oom(void) {
    fprintf(stderr, "axlang: runtime trap [R100] out-of-memory\n");
    fprintf(stderr, "  at <runtime>:0:0\n");
    fprintf(stderr, "  detail: allocation failed\n");
    fflush(stderr);
    exit(2);
}

/* ---- B4 自定义分配器后端：默认 NULL = malloc/calloc/free ---- */
static ax_alloc_fn   ax_backend_alloc  = NULL;
static ax_calloc_fn  ax_backend_calloc = NULL;
static ax_free_fn    ax_backend_free   = NULL;
static void*         ax_backend_ctx    = NULL;

void ax_alloc_set_backend(ax_alloc_fn alloc, ax_calloc_fn calloc_fn,
                          ax_free_fn free_fn, void* ctx) {
    /* 三者全 NULL 表示恢复默认；否则要求三者齐备（避免 alloc/free 不成对） */
    if (!alloc && !calloc_fn && !free_fn) {
        ax_backend_alloc = NULL;
        ax_backend_calloc = NULL;
        ax_backend_free = NULL;
        ax_backend_ctx = NULL;
        return;
    }
    if (!alloc || !calloc_fn || !free_fn) ax_trap(R_PANIC, __FILE__, __LINE__, 0,
        "allocator backend requires all three callbacks");
    ax_backend_alloc = alloc;
    ax_backend_calloc = calloc_fn;
    ax_backend_free = free_fn;
    ax_backend_ctx = ctx;
}

/* 底层实际内存来源：钩子非空走钩子，否则 malloc/calloc/free。
 * AX_GUARD_MEM 下，默认路径（无自定义后端）走 redzone/quarantine 加固版。 */
#ifdef AX_GUARD_MEM
static void* ax_guard_alloc(int64_t size);
static void* ax_guard_calloc(int64_t n, int64_t size);
static void  ax_guard_free(void* p);
#endif

static void* ax_mem_alloc(int64_t size) {
    void* p;
    if (ax_backend_alloc) {
        p = ax_backend_alloc(size, ax_backend_ctx);
    } else {
#ifdef AX_GUARD_MEM
        p = ax_guard_alloc(size);
#else
        p = malloc(size <= 0 ? 1 : (size_t)size);
#endif
    }
    if (!p) ax_oom();
    return p;
}
static void* ax_mem_calloc(int64_t n, int64_t size) {
    void* p;
    if (ax_backend_calloc) {
        p = ax_backend_calloc(n, size, ax_backend_ctx);
    } else {
#ifdef AX_GUARD_MEM
        p = ax_guard_calloc(n, size);
#else
        p = calloc(n <= 0 ? 1 : (size_t)n, size <= 0 ? 1 : (size_t)size);
#endif
    }
    if (!p) ax_oom();
    return p;
}
/* 全局 bump 池范围：release() 恢复默认后端后，池上对象（含 axlang 自动 drop
 * 传来的指针）绝不能交给系统 free() —— 按区间识别并跳过，杜绝悬垂释放。 */
static unsigned char* ax_pool_range_base = NULL;
static int64_t        ax_pool_range_size = 0;
static int ax_ptr_in_pool(const void* p) {
    if (!ax_pool_range_base || !p) return 0;
    const unsigned char* u = (const unsigned char*)p;
    return u >= ax_pool_range_base && u < ax_pool_range_base + ax_pool_range_size;
}

/* ---------------- 运行期指针有效性检查：死区表 ----------------
 * 已释放内存块登记至此表。ax_ptr_check 在解引用/下标前逐条比对，
 * 若指针落在任一已释放块范围内，触发 R_USE_AFTER_FREE（111）。
 * bump 池与 arena 上的指针不走 ax_free 单独释放，不登记死区；
 * 它们整体回收，访问已回收 arena 的指针属于逻辑错误，不在此检测范围。
 */
#define AX_MAX_DEAD_RECORDS 256
typedef struct { void* base; int64_t size; } ax_dead_record;
static ax_dead_record ax_dead_table[AX_MAX_DEAD_RECORDS];
static int ax_dead_count = 0;

void ax_ptr_dead(void* p, int64_t size) {
    if (!p) return;
    if (ax_dead_count < AX_MAX_DEAD_RECORDS) {
        ax_dead_table[ax_dead_count].base = p;
        ax_dead_table[ax_dead_count].size = size;
        ax_dead_count++;
    }
}

void ax_ptr_check(const void* p, const char* file, int line, int col) {
    if (!p) return;  /* NULL 已由 R_NULL_DEREF 处理，此处不再重复 */
    const unsigned char* u = (const unsigned char*)p;
    for (int i = 0; i < ax_dead_count; i++) {
        const unsigned char* base = (const unsigned char*)ax_dead_table[i].base;
        int64_t size = ax_dead_table[i].size;
        if (size < 0) {
            /* 大小未知，仅检查精确基址匹配 */
            if (u == base) {
                ax_trap(R_USE_AFTER_FREE, file, line, col,
                        "use-after-free: pointer to freed memory");
            }
        } else {
            if (u >= base && u < base + size) {
                ax_trap(R_USE_AFTER_FREE, file, line, col,
                        "use-after-free: pointer into freed memory");
            }
        }
    }
}

/* ---------------- 运行期 borrow tracking 实现 ----------------
 * 静态表记录活跃借用：[基址, 大小, 类型]。
 *
 * R_BORROW_ACTIVE（113）触发条件：
 *  1. free(x) 时，x 所指内存在 borrow table 中存在活跃借用（未被 release），
 *     即 free while borrowed → R_BORROW_ACTIVE（ax_borrow_check 中触发）。
 *  2. borrow table 已满（达到 AX_MAX_BORROW_RECORDS，默认 256），
 *     无法登记新的取地址借用 → R_BORROW_ACTIVE（ax_borrow_register 中触发）。
 *     表满不再静默丢弃，避免 borrow 追踪失效导致的漏检。
 *
 * 取地址 &x 时登记 borrow，free(x) 前检查，发现活跃借用则触发 R_BORROW_ACTIVE。
 */
typedef struct { void* base; int64_t size; int is_mut; } ax_borrow_record;
static ax_borrow_record ax_borrow_table[AX_MAX_BORROW_RECORDS];
static int ax_borrow_count = 0;

void ax_borrow_register(void* ptr, int64_t size, int is_mut) {
    if (!ptr) return;
    /* 若同一基址已登记，更新其 is_mut（独占借用优先） */
    for (int i = 0; i < ax_borrow_count; i++) {
        if (ax_borrow_table[i].base == ptr) {
            if (is_mut) ax_borrow_table[i].is_mut = 1;
            return;
        }
    }
    if (ax_borrow_count < AX_MAX_BORROW_RECORDS) {
        ax_borrow_table[ax_borrow_count].base = ptr;
        ax_borrow_table[ax_borrow_count].size = size;
        ax_borrow_table[ax_borrow_count].is_mut = is_mut;
        ax_borrow_count++;
        return;
    }
    /* 表满时不再静默丢弃：大量活跃借用意味着 free 时可能漏检，
     * 属于内存安全风险，触发 R_BORROW_ACTIVE（113） */
    ax_trap(R_BORROW_ACTIVE, __FILE__, __LINE__, 0,
            "borrow-active: borrow table full (%d records), cannot track new borrow",
            ax_borrow_count);
}

void ax_borrow_release(void* ptr) {
    if (!ptr) return;
    for (int i = 0; i < ax_borrow_count; i++) {
        if (ax_borrow_table[i].base == ptr) {
            /* 删除第 i 条，后续前移 */
            for (int j = i + 1; j < ax_borrow_count; j++)
                ax_borrow_table[j - 1] = ax_borrow_table[j];
            ax_borrow_count--;
            return;
        }
    }
}

void ax_borrow_check(const void* ptr) {
    if (!ptr) return;
    const unsigned char* u = (const unsigned char*)ptr;
    for (int i = 0; i < ax_borrow_count; i++) {
        const unsigned char* base = (const unsigned char*)ax_borrow_table[i].base;
        int64_t size = ax_borrow_table[i].size;
        if (size < 0) {
            if (u == base) {
                ax_trap(R_BORROW_ACTIVE, __FILE__, __LINE__, 0,
                        "borrow-active: free while borrowed (exact match)");
            }
        } else {
            if (u >= base && u < base + size) {
                ax_trap(R_BORROW_ACTIVE, __FILE__, __LINE__, 0,
                        "borrow-active: free while borrowed");
            }
        }
    }
}

#ifdef AX_GUARD_MEM
/* ---------------- AX_GUARD_MEM：分配器加固实现 ----------------
 * 布局：[real_ptr: void*][alloc_size: int64_t][guard1: AX_REDZONE_SIZE 字节 0xAA]
 *       [用户数据: size 字节][guard2: AX_REDZONE_SIZE 字节 0xAA]
 * 返回指针指向用户数据区，保持 16 字节对齐（AX_REDZONE_SIZE=32，8+8+32=48）。
 */

typedef struct { void* user_ptr; void* real_ptr; int64_t size; } ax_quarantine_record;
static ax_quarantine_record ax_quarantine_table[AX_MAX_QUARANTINE];
static int ax_quarantine_count = 0;

static void* ax_guard_alloc(int64_t size) {
    int64_t header = (int64_t)sizeof(void*) + (int64_t)sizeof(int64_t);
    int64_t total = header + AX_REDZONE_SIZE + size + AX_REDZONE_SIZE;
    if (total <= 0) total = 1;
    void* real = malloc((size_t)total);
    if (!real) ax_oom();

    /* 回写 real_ptr 自身，供 free 时回收底层内存 */
    memcpy(real, &real, sizeof(void*));
    /* 记录用户请求的大小，供 trailing guard 校验 */
    int64_t* szp = (int64_t*)((unsigned char*)real + sizeof(void*));
    *szp = size;

    /* 填充前导 guard */
    unsigned char* g1 = (unsigned char*)real + header;
    for (int64_t i = 0; i < AX_REDZONE_SIZE; i++) g1[i] = (unsigned char)AX_REDZONE_GUARD;

    /* 用户数据区 */
    void* user = g1 + AX_REDZONE_SIZE;

    /* 填充 trailing guard */
    unsigned char* g2 = (unsigned char*)user + size;
    for (int64_t i = 0; i < AX_REDZONE_SIZE; i++) g2[i] = (unsigned char)AX_REDZONE_GUARD;

    return user;
}

static void ax_guard_free(void* p) {
    if (!p) return;

    /* 0. 运行期 borrow tracking：free 前检查是否有活跃借用 → R_BORROW_ACTIVE（113） */
    ax_borrow_check(p);

    /* 1. 双重释放检测：指针已在死区表 → R_DOUBLE_FREE（112） */
    for (int i = 0; i < ax_dead_count; i++) {
        if (ax_dead_table[i].base == p) {
            ax_trap(R_DOUBLE_FREE, __FILE__, __LINE__, 0,
                    "double free: pointer already freed");
        }
    }

    /* 回收 real_ptr 与 size */
    int64_t header = (int64_t)sizeof(void*) + (int64_t)sizeof(int64_t);
    void* real;
    memcpy(&real, (unsigned char*)p - header, sizeof(void*));
    int64_t* szp = (int64_t*)((unsigned char*)real + sizeof(void*));
    int64_t size = *szp;

    /* 2. Redzone 完整性校验 → R_INDEX（缓冲区溢出） */
    unsigned char* g1 = (unsigned char*)p - AX_REDZONE_SIZE;
    for (int64_t i = 0; i < AX_REDZONE_SIZE; i++) {
        if (g1[i] != (unsigned char)AX_REDZONE_GUARD) {
            ax_trap(R_INDEX, __FILE__, __LINE__, 0,
                    "heap buffer overflow: leading redzone corrupted at offset %" PRId64, i);
        }
    }
    unsigned char* g2 = (unsigned char*)p + size;
    for (int64_t i = 0; i < AX_REDZONE_SIZE; i++) {
        if (g2[i] != (unsigned char)AX_REDZONE_GUARD) {
            ax_trap(R_INDEX, __FILE__, __LINE__, 0,
                    "heap buffer overflow: trailing redzone corrupted at offset %" PRId64, i);
        }
    }

    /* 3. Quarantine：不立即 libc free，毒化后入表；表满时释放最旧条目 */
    if (ax_quarantine_count < AX_MAX_QUARANTINE) {
        for (int64_t i = 0; i < size; i++) ((unsigned char*)p)[i] = (unsigned char)AX_QUARANTINE_POISON;
        ax_quarantine_table[ax_quarantine_count].user_ptr = p;
        ax_quarantine_table[ax_quarantine_count].real_ptr = real;
        ax_quarantine_table[ax_quarantine_count].size = size;
        ax_quarantine_count++;
    } else {
        free(ax_quarantine_table[0].real_ptr);
        for (int i = 1; i < ax_quarantine_count; i++)
            ax_quarantine_table[i - 1] = ax_quarantine_table[i];
        ax_quarantine_count--;
        for (int64_t i = 0; i < size; i++) ((unsigned char*)p)[i] = (unsigned char)AX_QUARANTINE_POISON;
        ax_quarantine_table[ax_quarantine_count].user_ptr = p;
        ax_quarantine_table[ax_quarantine_count].real_ptr = real;
        ax_quarantine_table[ax_quarantine_count].size = size;
        ax_quarantine_count++;
    }

    /* 登记死区表，供 ax_ptr_check 的 use-after-free 检测 */
    ax_ptr_dead(p, size);
}

static void* ax_guard_calloc(int64_t n, int64_t size) {
    int64_t total = n * size;
    void* p = ax_guard_alloc(total);
    if (p && total > 0) memset(p, 0, (size_t)total);
    return p;
}
#endif /* AX_GUARD_MEM */

static void ax_mem_free(void* p) {
    if (!p) return;
    if (ax_ptr_in_pool(p)) return;  /* 池内存不交给 free：bump 按池整体归还 */
#ifdef AX_GUARD_MEM
    if (!ax_backend_free) {
        ax_guard_free(p);
        return;
    }
#endif
    /* 运行期 borrow tracking：free 前检查是否有活跃借用 → R_BORROW_ACTIVE（113） */
    ax_borrow_check(p);
    /* 登记已释放块（大小未知，后续检查按精确基址匹配） */
    ax_ptr_dead(p, -1);
    if (ax_backend_free) ax_backend_free(p, ax_backend_ctx);
    else free(p);
}

void* ax_alloc(int64_t size) {
#ifdef AX_TRACK_MEM
    return ax_alloc_tracked(size, __FILE__, __LINE__);
#else
    return ax_mem_alloc(size);
#endif
}

void* ax_calloc(int64_t n, int64_t size) {
#ifdef AX_TRACK_MEM
    return ax_calloc_tracked(n, size, __FILE__, __LINE__);
#else
    return ax_mem_calloc(n, size);
#endif
}

void ax_free(void* p) {
    /* 字符串登记表注销：任何释放路径（直接 ax_free / ax_str_free / arena）
       都不留下悬空登记；不在册的指针为 O(1) 空查询。登记表为空时零开销。 */
    ax_str_owned_forget(p);
#ifdef AX_TRACK_MEM
    ax_free_tracked(p);
#else
    ax_mem_free(p);
#endif
}

/* ---- 内置 bump 静态池（纯 C11） ---- */
void ax_bump_init(ax_bump_pool* pool, void* buffer, int64_t size) {
    if (!pool || !buffer || size <= 0) ax_trap(R_PANIC, __FILE__, __LINE__, 0,
        "bump pool init requires valid buffer and positive size");
    pool->base = (unsigned char*)buffer;
    pool->size = size;
    pool->used = 0;
}
void* ax_bump_alloc(ax_bump_pool* pool, int64_t size) {
    if (!pool || !pool->base) return NULL;
    if (size <= 0) size = 1;
    /* 8 字节对齐，保证 int64/double/pointer 对齐要求 */
    int64_t align = (int64_t)sizeof(void*);
    int64_t padded = (size + align - 1) / align * align;
    if (pool->used + padded > pool->size) return NULL;  /* 耗尽 → ax_mem_alloc 触发 R100 */
    void* p = pool->base + pool->used;
    pool->used += padded;
    return p;
}
void ax_bump_reset(ax_bump_pool* pool) {
    if (pool) pool->used = 0;
}

/* 全局单池 + 后端回调（B4） */
static ax_bump_pool ax_g_pool = { NULL, 0, 0 };
static void* ax_bp_alloc(int64_t size, void* ctx) {
    (void)ctx;
    return ax_bump_alloc(&ax_g_pool, size);
}
static void* ax_bp_calloc(int64_t n, int64_t size, void* ctx) {
    (void)ctx;
    int64_t total = n * size;
    void* p = ax_bump_alloc(&ax_g_pool, total);
    if (p && total > 0) memset(p, 0, (size_t)total);
    return p;
}
static void ax_bp_free(void* p, void* ctx) {
    (void)p; (void)ctx;  /* bump 池：按池 reset 整体归还，单次 free 为空操作 */
}
void ax_bump_use(void* buffer, int64_t size) {
    ax_bump_init(&ax_g_pool, buffer, size);
    ax_pool_range_base = ax_g_pool.base;
    ax_pool_range_size = ax_g_pool.size;
    ax_alloc_set_backend(ax_bp_alloc, ax_bp_calloc, ax_bp_free, NULL);
}
/* malloc 建池版：池内存来自一次 malloc（axlang 包装层 use(size) 走这里），
 * 之后池内所有分配不再触碰 malloc。注意：池内存不随 release() 释放 ——
 * bump 语义是"整体归还"，池上对象的生命周期由用户通过 reset() 管理，
 * release 后池内存随进程退出回收（与嵌入式静态池 ax_bump_use 同形态）；
 * 释放路径按池区间识别并跳过 free，release 后自动 drop 传入的池指针安全。 */
void ax_bump_use_malloc(int64_t size) {
    void* buf = malloc(size <= 0 ? 1 : (size_t)size);
    if (!buf) ax_oom();
    ax_bump_init(&ax_g_pool, buf, size);
    ax_pool_range_base = ax_g_pool.base;
    ax_pool_range_size = ax_g_pool.size;
    ax_alloc_set_backend(ax_bp_alloc, ax_bp_calloc, ax_bp_free, NULL);
}
void ax_bump_reset_global(void) {
    ax_bump_reset(&ax_g_pool);
}
void ax_bump_release(void) {
    ax_alloc_set_backend(NULL, NULL, NULL, NULL);
}

/* ---------------- per-container arena（区域分配器） ---------------- */
/* ax_arena 为不透明结构，实际定义在此文件内。ax_arena_alloc 在 arena 内按 bump
 * 指针分配（8 字节对齐），arena_free 一次性回收 arena 内全部内存并释放 arena 自身。 */
typedef struct ax_arena {
    void**   items;
    int64_t  n;
    int64_t  cap;
    uint8_t* buf;
    int64_t  buf_size;
    int64_t  buf_used;
} ax_arena;

ax_arena* ax_arena_create(void) {
    ax_arena* ar = (ax_arena*)ax_alloc((int64_t)sizeof(ax_arena));
    if (!ar) ax_oom();
    ar->items = NULL;
    ar->n = 0;
    ar->cap = 0;
    ar->buf = NULL;
    ar->buf_size = 0;
    ar->buf_used = 0;
    return ar;
}

ax_arena* ax_arena_alloc(ax_arena* ar, int64_t size) {
    if (!ar) return NULL;
    if (size <= 0) return NULL;
    /* 8 字节对齐 */
    const int64_t align = 8;
    int64_t off = (ar->buf_used + (align - 1)) & ~(align - 1);
    if (off + size > ar->buf_size) {
        /* 当前缓冲区不足，新申请一块并登记到 items，由 arena_free 统一回收 */
        int64_t chunk = size > 4096 ? size : 4096;
        uint8_t* nb = (uint8_t*)ax_alloc(chunk);
        if (!nb) ax_oom();
        if (ar->n >= ar->cap) {
            int64_t nc = ar->cap == 0 ? 8 : ar->cap * 2;
            void** ni = (void**)ax_alloc(nc * (int64_t)sizeof(void*));
            if (!ni) ax_oom();
            if (ar->items && ar->n > 0) {
                memcpy(ni, ar->items, (size_t)ar->n * sizeof(void*));
            }
            if (ar->items) ax_free(ar->items);
            ar->items = ni;
            ar->cap = nc;
        }
        ar->items[ar->n] = nb;
        ar->n++;
        ar->buf = nb;
        ar->buf_size = chunk;
        ar->buf_used = 0;
        off = 0;
    }
    void* p = ar->buf + off;
    ar->buf_used = off + size;
    return (ax_arena*)p;
}

ax_arena* ax_arena_arr_alloc(ax_arena* ar, int64_t n, int64_t esz) {
    if (n <= 0 || esz <= 0) return NULL;
    return ax_arena_alloc(ar, n * esz);
}

void* ax_arena_map_entries_alloc(ax_arena* ar, int64_t cap) {
    if (cap <= 0) return NULL;
    return (void*)ax_arena_alloc(ar, cap * (int64_t)sizeof(ax_mentry));
}

void* ax_arena_map_idx_alloc(ax_arena* ar, int64_t cap) {
    if (cap <= 0) return NULL;
    ax_arena* p = ax_arena_alloc(ar, cap * (int64_t)sizeof(int32_t));
    if (p) memset(p, 0, (size_t)(cap * (int64_t)sizeof(int32_t)));  /* 开放寻址 idx 须为 0 初值 */
    return (void*)p;
}

/* 在指定 arena 内向 map 插入一对 key/value：key/value 存储由 arena 分配，
   由 arena_free 一次性回收。调用者需先通过 arena_map_alloc / arena_map_idx_alloc
   预分配 entries/idx 缓冲区，并自行完成 ax_map_init（设置 m->entries/m->idx/
   m->cap 足够大，避免触发 ax_alloc 的 map_grow/map_rehash）。本函数仅在 arena
   内分配 key/value 副本并插入 entries，不触碰 ax_alloc。 */
static uint64_t key_hash(const void* k, int kind);
static int64_t map_find(ax_map* m, const void* k, uint64_t h, int64_t* slot);
void ax_arena_map_put_arena(ax_arena* ar, void* m, const void* k, const void* v) {
    if (!ar || !m || !k || !v) return;
    ax_map* mp = (ax_map*)m;
    if (mp->len >= mp->cap) return;  /* 容量不足，不自动 grow（arena 版本不自动扩容） */
    uint64_t h = key_hash(k, mp->khash);
    int64_t slot = -1;
    int64_t ei = map_find(mp, k, h, &slot);
    if (ei >= 0) {
        /* key 已存在：在 arena 内重新分配 value 并替换 */
        void* nv = ax_arena_alloc(ar, (int64_t)mp->vsz);
        if (!nv) ax_oom();
        memcpy(nv, v, (size_t)mp->vsz);
        mp->entries[ei].v = nv;
        return;
    }
    void* kc = ax_arena_alloc(ar, (int64_t)mp->ksz);
    void* vc = ax_arena_alloc(ar, (int64_t)mp->vsz);
    if (!kc || !vc) ax_oom();
    memcpy(kc, k, (size_t)mp->ksz);
    memcpy(vc, v, (size_t)mp->vsz);
    mp->entries[mp->len].hash = h;
    mp->entries[mp->len].k = kc;
    mp->entries[mp->len].v = vc;
    /* 建立开放寻址索引（idx 为 entry 下标 +1，0 表示空） */
    {
        int64_t mask = mp->idxcap - 1;
        int64_t pos = (int64_t)(h & (uint64_t)mask);
        while (mp->idx[pos] != 0) pos = (pos + 1) & mask;
        mp->idx[pos] = (int32_t)(mp->len + 1);
    }
    mp->len++;
}

void ax_arena_free(ax_arena* ar) {
    if (!ar) return;
    for (int64_t i = 0; i < ar->n; i++) {
        ax_free(ar->items[i]);
    }
    ax_free(ar->items);
    ax_free(ar);
}

ax_arena* ax_arena_adopt(ax_arena* ar, void* p) {
    /* 收养的块改由 arena 统一释放：从字符串自有缓冲区登记表注销，
       使 free() 对它退化为空操作，避免 arena_free 与 free 双重释放。 */
    ax_str_owned_forget(p);
    if (!ar) return (ax_arena*)p;
    if (ar->n >= ar->cap) {
        int64_t nc = ar->cap == 0 ? 8 : ar->cap * 2;
        void** ni = (void**)ax_alloc(nc * (int64_t)sizeof(void*));
        if (!ni) ax_oom();
        if (ar->items && ar->n > 0) {
            memcpy(ni, ar->items, (size_t)ar->n * sizeof(void*));
        }
        if (ar->items) ax_free(ar->items);
        ar->items = ni;
        ar->cap = nc;
    }
    ar->items[ar->n] = p;
    ar->n++;
    return (ax_arena*)p;
}

#ifdef AX_TRACK_MEM
static ax_alloc_record ax_alloc_table[AX_MAX_ALLOC_RECORDS];
static int ax_alloc_count = 0;
/* 追踪表本身必须线程安全：多线程并发 ax_alloc/ax_free 时若无锁，
   alloc_count++ 会丢失更新、表项写入会互相覆盖，导致泄漏统计失真。
   调试设施，仅 AX_TRACK_MEM 下存在；生产构建无锁、零开销。
   锁只包住表操作（临界区极小），malloc/free 在锁外执行。
   Windows 用 SRWLOCK（可静态初始化、无需构造）；POSIX 用静态 mutex。*/
#ifdef _WIN32
static SRWLOCK ax_alloc_lock = SRWLOCK_INIT;
#define AX_TRACK_LOCK()   AcquireSRWLockExclusive(&ax_alloc_lock)
#define AX_TRACK_UNLOCK() ReleaseSRWLockExclusive(&ax_alloc_lock)
#elif defined(AX_FREESTANDING)
/* 裸机：无 OS 锁原语。AX_TRACK_MEM 为调试设施，裸机泄漏追踪仅支持单线程。 */
#define AX_TRACK_LOCK()   (void)0
#define AX_TRACK_UNLOCK() (void)0
#else
static pthread_mutex_t ax_alloc_lock = PTHREAD_MUTEX_INITIALIZER;
#define AX_TRACK_LOCK()   pthread_mutex_lock(&ax_alloc_lock)
#define AX_TRACK_UNLOCK() pthread_mutex_unlock(&ax_alloc_lock)
#endif

void* ax_alloc_tracked(int64_t size, const char* file, int line) {
    void* p = ax_mem_alloc(size);
    AX_TRACK_LOCK();
    if (ax_alloc_count < AX_MAX_ALLOC_RECORDS) {
        ax_alloc_table[ax_alloc_count].ptr = p;
        ax_alloc_table[ax_alloc_count].size = size;
        ax_alloc_table[ax_alloc_count].file = file;
        ax_alloc_table[ax_alloc_count].line = line;
#ifdef _WIN32
        /* 跳过 ax_alloc_tracked 自身，从调用者开始回溯 */
        ax_alloc_table[ax_alloc_count].callstack_depth =
            (int)CaptureStackBackTrace(1, 16,
                                       ax_alloc_table[ax_alloc_count].callstack, NULL);
#else
        ax_alloc_table[ax_alloc_count].callstack_depth = 0;
#endif
        ax_alloc_count++;
    }
    AX_TRACK_UNLOCK();
    return p;
}

void* ax_calloc_tracked(int64_t n, int64_t size, const char* file, int line) {
    void* p = ax_mem_calloc(n, size);
    AX_TRACK_LOCK();
    if (ax_alloc_count < AX_MAX_ALLOC_RECORDS) {
        ax_alloc_table[ax_alloc_count].ptr = p;
        ax_alloc_table[ax_alloc_count].size = n * size;
        ax_alloc_table[ax_alloc_count].file = file;
        ax_alloc_table[ax_alloc_count].line = line;
#ifdef _WIN32
        /* 跳过 ax_calloc_tracked 自身，从调用者开始回溯 */
        ax_alloc_table[ax_alloc_count].callstack_depth =
            (int)CaptureStackBackTrace(1, 16,
                                       ax_alloc_table[ax_alloc_count].callstack, NULL);
#else
        ax_alloc_table[ax_alloc_count].callstack_depth = 0;
#endif
        ax_alloc_count++;
    }
    AX_TRACK_UNLOCK();
    return p;
}

void ax_free_tracked(void* p) {
    if (!p) return;
    AX_TRACK_LOCK();
    for (int i = 0; i < ax_alloc_count; i++) {
        if (ax_alloc_table[i].ptr == p) {
            ax_alloc_table[i] = ax_alloc_table[ax_alloc_count - 1];
            ax_alloc_count--;
            break;
        }
    }
    AX_TRACK_UNLOCK();
    ax_mem_free(p);
}
#endif /* AX_TRACK_MEM */

void ax_rt_dump_leaks(void) {
#ifdef AX_TRACK_MEM
    /* 持锁做快照，再在锁外做 IO：既避免与并发 alloc/free 竞态，
       也不在临界区内调用 fprintf（可能加锁/分配，导致递归或死锁）。*/
    /* 静态快照：避免在小栈线程上分配 4096*32B≈128KB 栈帧。dump 通常单线程调用。 */
    static ax_alloc_record snap[AX_MAX_ALLOC_RECORDS];
    int n;
    AX_TRACK_LOCK();
    n = ax_alloc_count;
    for (int i = 0; i < n; i++) snap[i] = ax_alloc_table[i];
    AX_TRACK_UNLOCK();

    if (n == 0) {
        fprintf(stderr, "axlang: memory leak check: no leaks detected\n");
        return;
    }
    fprintf(stderr, "axlang: memory leak check: %d leaked allocation(s)\n", n);
    int64_t total = 0;
    for (int i = 0; i < n; i++) {
        total += snap[i].size;
        fprintf(stderr, "  leaked %lld bytes at %s:%d (ptr=%p)\n",
                (long long)snap[i].size,
                snap[i].file ? snap[i].file : "<unknown>",
                snap[i].line,
                snap[i].ptr);
#ifdef _WIN32
        if (snap[i].callstack_depth > 0) {
            fprintf(stderr, "    callstack:");
            for (int k = 0; k < snap[i].callstack_depth; k++) {
                fprintf(stderr, " %p", snap[i].callstack[k]);
            }
            fprintf(stderr, "\n");
        }
#endif
    }
    fprintf(stderr, "axlang: total leaked: %lld bytes\n", (long long)total);
#else
    /* 生产构建：泄漏检测已禁用（未定义 AX_TRACK_MEM），无运行时开销 */
    (void)0;
#endif
}

/* ================================================================ UTF-8 */
/* ax_write_stdout / ax_write_stderr 已改为 axrt.h 中的 static inline，
 * 在调用点直接内联，避免跨编译单元按值传 ax_str 时 GCC -O2 误算 s.buf
 * 偏移量（把 heap 指针当 buf 读取，导致字符串输出乱码）。裸机构建
 * 走 axrt.h 内同名 inline（ax_bm_write_console）。此处不再出现外部
 * 定义，防止与头文件 inline 及 axrt_syms.c 外部定义重复。 */

/* ================================================================ builder */

int i128_is_zero(ax_i128 v) { return v.hi == 0 && v.lo == 0; }

/* 将 ax_i128 除以 uint64_t（除数 > 0），返回商和余数。 */

/* 将 ax_i128 除以 uint64_t（除数 > 0），返回商和余数。 */
void i128_div_u64(ax_i128 v, uint64_t d, ax_i128* q, uint64_t* r) {
    ax_i128 quotient = i128_from_i64(0);
    uint64_t rem = 0;
    if (v.hi < 0) {
        ax_i128 av = i128_neg(v);
        i128_div_u64(av, d, q, r);
        *q = i128_neg(*q);
        if (*r != 0) { *r = d - *r; ax_i128 one = i128_from_i64(1); ax_i128 q2; i128_add(*q, one, &q2); *q = q2; }
        return;
    }
    uint64_t hi = (uint64_t)v.hi;
    uint64_t lo = v.lo;
    for (int i = 63; i >= 0; i--) {
        rem = (rem << 1) | ((hi >> i) & 1u);
        if (rem >= d) { rem -= d; quotient.lo |= (1uLL << i); }
    }
    for (int i = 63; i >= 0; i--) {
        rem = (rem << 1) | ((lo >> i) & 1u);
        if (rem >= d) { rem -= d; quotient.lo |= (1uLL << i); }
    }
    quotient.hi = 0;
    *q = quotient;
    *r = rem;
}


/* ================================================================ 数组 */
void ax_arr_init(ax_arr* a) { a->len = 0; a->cap = 0; a->data = NULL; }


void ax_arr_from(void* out, const void* src, int64_t n, int64_t esz) {
    ax_arr* a = (ax_arr*)out;
    a->len = n;
    a->cap = n;
    if (n <= 0) { a->data = NULL; return; }
    a->data = ax_alloc(n * esz);
    memcpy(a->data, src, (size_t)(n * esz));
}


ax_arr ax_arr_of(const void* src, int64_t n, int64_t esz) {
    ax_arr a;
    ax_arr_from(&a, src, n, esz);
    return a;
}



void* ax_arr_at(ax_arr* a, int64_t i, int64_t esz, const char* f, int l, int c) {
    if (i < 0 || i >= a->len)
        ax_trap(R_INDEX, f, l, c, "index %" PRId64 ", len %" PRId64, i, a->len);
    return (uint8_t*)a->data + i * esz;
}


int ax_arr_try_at(ax_arr* a, int64_t i, int64_t esz, void* out) {
    if (i < 0 || i >= a->len) return 1;
    memcpy(out, (uint8_t*)a->data + i * esz, (size_t)esz);
    return 0;
}


void ax_arr_pop(ax_arr* a, void* out, int64_t esz, const char* f, int l, int c) {
    if (a->len == 0) ax_trap(R_INDEX, f, l, c, "pop from empty array (len 0)");
    memcpy(out, (uint8_t*)a->data + (a->len - 1) * esz, (size_t)esz);
    a->len--;
}


void ax_arr_remove(ax_arr* a, int64_t i, int64_t esz, const char* f, int l, int c) {
    if (i < 0 || i >= a->len)
        ax_trap(R_INDEX, f, l, c, "remove index %" PRId64 ", len %" PRId64, i, a->len);
    memmove((uint8_t*)a->data + i * esz,
            (uint8_t*)a->data + (i + 1) * esz,
            (size_t)((a->len - i - 1) * esz));
    a->len--;
}


void ax_arr_delete_range(ax_arr* a, int64_t i, int64_t j, int64_t esz, const char* f, int l, int c) {
    if (i < 0 || i > a->len)
        ax_trap(R_INDEX, f, l, c, "delete start index %" PRId64 ", len %" PRId64, i, a->len);
    if (j < i || j > a->len)
        ax_trap(R_INDEX, f, l, c, "delete end index %" PRId64 ", start %" PRId64 ", len %" PRId64, j, i, a->len);
    if (i == j) return;
    int64_t n = j - i;
    memmove((uint8_t*)a->data + i * esz,
            (uint8_t*)a->data + j * esz,
            (size_t)((a->len - j) * esz));
    a->len -= n;
}


void ax_arr_clear(ax_arr* a) { a->len = 0; }



/* ================================================================ map */
static uint64_t hash_bytes(const uint8_t* p, int64_t n) {
    uint64_t h = 0x811C9DC5u;
    for (int64_t i = 0; i < n; i++) {
        h ^= p[i];
        h *= 0x01000193u;
    }
    return h ? h : 1;
}

static uint64_t key_hash(const void* k, int kind) {
    switch (kind) {
    case 0: { int64_t v; memcpy(&v, k, 8); uint64_t x = (uint64_t)v; x ^= x >> 33; x *= 0xff51afd7ed558ccdULL; x ^= x >> 33; return x ? x : 1; }
    case 1: { ax_str s; memcpy(&s, k, sizeof s); return hash_bytes(ax_str_data(s), ax_str_len(s)); }
    case 2: { uint8_t v; memcpy(&v, k, 1); return (uint64_t)v + 1; }
    case 3: { ax_dec d; memcpy(&d, k, sizeof d); uint64_t x = d.coeff.lo ^ ((uint64_t)d.scale << 32); x ^= x >> 33; return x ? x : 1; }
    case 4: { uint32_t v; memcpy(&v, k, 4); return (uint64_t)v + 1; }
    default: {
        uint64_t v; memcpy(&v, k, 8);
        uint64_t x = v; x ^= x >> 33; x *= 0xff51afd7ed558ccdULL; x ^= x >> 33;
        return x ? x : 1;
    }
    }
}

static int key_eq(const void* a, const void* b, int kind, int64_t ksz) {
    if (kind == 1) {
        ax_str x, y;
        memcpy(&x, a, sizeof x);
        memcpy(&y, b, sizeof y);
        return ax_str_eq(x, y);
    }
    if (kind == 3) {
        ax_dec x, y;
        memcpy(&x, a, sizeof x);
        memcpy(&y, b, sizeof y);
        return ax_dec_cmp(x, y) == 0;
    }
    return memcmp(a, b, (size_t)ksz) == 0;
}


void ax_map_init(ax_map* m, int khash, int64_t ksz, int64_t vsz) {
    m->len = 0;
    m->cap = 0;
    m->entries = NULL;
    m->idx = NULL;
    m->idxcap = 0;
    m->seed = 0;
    m->ksz = ksz;
    m->vsz = vsz;
    m->khash = khash;
}

static void map_rehash(ax_map* m, int64_t newcap) {
    if (m->idx) ax_free(m->idx);
    m->idx = (int32_t*)ax_calloc(newcap, (int64_t)sizeof(int32_t));
    m->idxcap = newcap;
    for (int64_t i = 0; i < m->len; i++) {
        uint64_t h = m->entries[i].hash;
        int64_t pos = (int64_t)(h & (uint64_t)(newcap - 1));
        while (m->idx[pos] != 0) pos = (pos + 1) & (newcap - 1);
        m->idx[pos] = (int32_t)(i + 1);
    }
}

static int64_t map_find(ax_map* m, const void* k, uint64_t h, int64_t* slot) {
    if (m->idxcap == 0) { if (slot) *slot = -1; return -1; }
    int64_t mask = m->idxcap - 1;
    int64_t pos = (int64_t)(h & (uint64_t)mask);
    while (m->idx[pos] != 0) {
        int64_t ei = m->idx[pos] - 1;
        if (m->entries[ei].hash == h &&
            key_eq(m->entries[ei].k, k, m->khash, m->ksz)) {
            if (slot) *slot = pos;
            return ei;
        }
        pos = (pos + 1) & mask;
    }
    if (slot) *slot = pos;
    return -1;
}

static void map_grow(ax_map* m) {
    if (m->len < m->cap) return;
    int64_t cap = m->cap ? m->cap * 2 : 8;
    ax_mentry* ne = (ax_mentry*)ax_alloc(cap * (int64_t)sizeof(ax_mentry));
    if (m->len) memcpy(ne, m->entries, (size_t)m->len * sizeof(ax_mentry));
    if (m->entries) ax_free(m->entries);
    m->entries = ne;
    m->cap = cap;
}

void* ax_map_get(ax_map* m, const void* k) {
    uint64_t h = key_hash(k, m->khash);
    int64_t ei = map_find(m, k, h, NULL);
    if (ei < 0) return NULL;
    return m->entries[ei].v;
}


int ax_map_has(ax_map* m, const void* k) {
    uint64_t h = key_hash(k, m->khash);
    return map_find(m, k, h, NULL) >= 0;
}

void* ax_map_get_chk(ax_map* m, const void* k, const char* f, int l, int c,
                     const char* keydesc) {
    void* v = ax_map_get(m, k);
    if (!v) ax_trap(R_INDEX, f, l, c, "key not found: %s", keydesc ? keydesc : "?");
    return v;
}


void ax_map_put(ax_map* m, const void* k, const void* v) {
    uint64_t h = key_hash(k, m->khash);
    int64_t slot = -1;
    int64_t ei = map_find(m, k, h, &slot);
    if (ei >= 0) {
        memcpy(m->entries[ei].v, v, (size_t)m->vsz);
        return;
    }
    if (m->idxcap == 0 || (m->len + 1) * 10 >= m->idxcap * 7) {
        int64_t nc = m->idxcap ? m->idxcap * 2 : 16;
        map_rehash(m, nc);
    }
    map_grow(m);
    void* kc = ax_alloc(m->ksz);
    void* vc = ax_alloc(m->vsz);
    memcpy(kc, k, (size_t)m->ksz);
    memcpy(vc, v, (size_t)m->vsz);
    m->entries[m->len].hash = h;
    m->entries[m->len].k = kc;
    m->entries[m->len].v = vc;
    m->len++;
    map_rehash(m, m->idxcap);
}


void ax_map_remove(ax_map* m, const void* k) {
    uint64_t h = key_hash(k, m->khash);
    int64_t ei = map_find(m, k, h, NULL);
    if (ei < 0) return;
    /* 键/值副本是 put 时 ax_alloc 出来的独立块，移除必须释放；
       memmove 后尾槽残留旧指针，一并清空，避免 free 时重复释放。 */
    ax_free(m->entries[ei].k);
    ax_free(m->entries[ei].v);
    memmove(&m->entries[ei], &m->entries[ei + 1],
            (size_t)(m->len - ei - 1) * sizeof(ax_mentry));
    m->len--;
    m->entries[m->len].hash = 0;
    m->entries[m->len].k = NULL;
    m->entries[m->len].v = NULL;
    map_rehash(m, m->idxcap);
}


void ax_map_clear(ax_map* m) {
    /* 条目里的 key/value 是 put 时逐条 ax_alloc 出来的独立副本，
       清空必须释放，否则每次 clear 都把已有键值漏掉。 */
    for (int64_t i = 0; i < m->len; i++) {
        ax_free(m->entries[i].k);
        ax_free(m->entries[i].v);
    }
    m->len = 0;
    if (m->idxcap) memset(m->idx, 0, (size_t)m->idxcap * sizeof(int32_t));
}

void ax_map_free(ax_map* m) {
    if (!m) return;
    for (int64_t i = 0; i < m->len; i++) {
        ax_free(m->entries[i].k);
        ax_free(m->entries[i].v);
    }
    ax_free(m->entries);
    ax_free(m->idx);
    m->entries = NULL;
    m->idx = NULL;
    m->len = 0;
    m->cap = 0;
    m->idxcap = 0;
}


void ax_map_delete_func(ax_map* m, int (*f)(const void* k, void* ctx), void* ctx) {
    ax_arr keys = ax_map_keys(m);
    for (int64_t i = 0; i < keys.len; i++) {
        const void* k = (const uint8_t*)keys.data + i * m->ksz;
        if (f(k, ctx)) {
            ax_map_remove(m, k);
        }
    }
}


ax_arr ax_map_keys(ax_map* m) {
    ax_arr keys;
    ax_arr_init(&keys);
    for (int64_t i = 0; i < m->len; i++) {
        ax_arr_push(&keys, m->entries[i].k, (int64_t)m->ksz);
    }
    return keys;
}

/* 返回所有值的副本组成的 ax_arr（按插入顺序，元素大小为 m->vsz） */

/* 返回所有值的副本组成的 ax_arr（按插入顺序，元素大小为 m->vsz） */
ax_arr ax_map_values(ax_map* m) {
    ax_arr vals;
    ax_arr_init(&vals);
    for (int64_t i = 0; i < m->len; i++) {
        ax_arr_push(&vals, m->entries[i].v, (int64_t)m->vsz);
    }
    return vals;
}

/* 值相等比较：string 用 ax_str_eq，decimal 用 ax_dec_cmp==0，其余按字节 */
static int map_value_eq(const void* a, const void* b, int64_t vsz) {
    if (vsz == (int64_t)sizeof(ax_str)) {
        ax_str x, y;
        memcpy(&x, a, sizeof x);
        memcpy(&y, b, sizeof y);
        return ax_str_eq(x, y);
    }
    if (vsz == (int64_t)sizeof(ax_dec)) {
        ax_dec x, y;
        memcpy(&x, a, sizeof x);
        memcpy(&y, b, sizeof y);
        return ax_dec_cmp(x, y) == 0;
    }
    return memcmp(a, b, (size_t)vsz) == 0;
}

/* 深拷贝 map：新建独立的 entries/idx，键值元素按 ax_map_put 浅拷贝，
 * 返回独立副本（对标 Go maps.Clone）。 */

/* 深拷贝 map：新建独立的 entries/idx，键值元素按 ax_map_put 浅拷贝，
 * 返回独立副本（对标 Go maps.Clone）。 */
ax_map ax_map_clone(const ax_map* m) {
    ax_map n;
    ax_map_init(&n, m->khash, m->ksz, m->vsz);
    for (int64_t i = 0; i < m->len; i++) {
        ax_map_put(&n, m->entries[i].k, m->entries[i].v);
    }
    return n;
}

/* 将 src 的全部键值复制到 dst（已存在键被覆盖），对标 Go maps.Copy。 */

/* 将 src 的全部键值复制到 dst（已存在键被覆盖），对标 Go maps.Copy。 */
void ax_map_copy_into(ax_map* dst, const ax_map* src) {
    for (int64_t i = 0; i < src->len; i++) {
        ax_map_put(dst, src->entries[i].k, src->entries[i].v);
    }
}

/* 判断两个 map 是否相等（同长度、同键且对应值相等），对标 Go maps.Equal。 */

/* 判断两个 map 是否相等（同长度、同键且对应值相等），对标 Go maps.Equal。 */
int ax_map_equal(const ax_map* a, const ax_map* b) {
    if (a->len != b->len) return 0;
    if (a->khash != b->khash) return 0;
    for (int64_t i = 0; i < a->len; i++) {
        const void* k = a->entries[i].k;
        const void* v = a->entries[i].v;
        if (!ax_map_has(b, k)) return 0;
        void* bv = ax_map_get(b, k);
        if (!map_value_eq(v, bv, a->vsz)) return 0;
    }
    return 1;
}

/* ================================================================ 装箱 */
ax_box* ax_box_new(uint32_t tag, const void* payload, int64_t size) {
    ax_box* b = (ax_box*)ax_alloc((int64_t)sizeof(ax_box));
    b->tag = tag;
    b->size = size;
    b->payload = ax_alloc(size);
    if (size > 0 && payload) memcpy(b->payload, payload, (size_t)size);
    return b;
}

void ax_box_free(ax_box* b) {
    if (!b) return;
    /* 字符串 box：释放登记在册的堆缓冲区 */
    if (b->tag == AX_TAG_STRING && b->payload) {
        ax_str* s = (ax_str*)b->payload;
        ax_str_free(s);
    }
    /* 对象 box（ax_map，tag==0，size==sizeof(ax_map)）：递归释放 map 键的字符串缓冲区和值的子 box */
    if (b->tag == 0 && b->size == (int64_t)sizeof(ax_map) && b->payload) {
        ax_map* m = (ax_map*)b->payload;
        for (int64_t i = 0; i < m->len; i++) {
            ax_str* k = (ax_str*)m->entries[i].k;
            ax_str_free(k);                       /* 释放 key 的字符串缓冲区 */
            ax_box** vb = (ax_box**)m->entries[i].v;
            if (*vb) { ax_box_free(*vb); *vb = NULL; }  /* 递归释放 value box */
        }
        ax_map_free(m);
    }
    ax_free(b->payload);
    b->payload = NULL;
    ax_free(b);
}

static void box_check(ax_box* b, uint32_t want, const char* f, int l, int c) {
    if (!b || b->tag != want) {
        ax_trap(R_CONVERT, f, l, c, "unbox tag mismatch: box=%u want=%u",
                b ? b->tag : 0u, want);
    }
}

int64_t ax_unbox_int(ax_box* b, const char* f, int l, int c) {
    box_check(b, AX_TAG_INT, f, l, c);
    int64_t v; memcpy(&v, b->payload, 8); return v;
}

double ax_unbox_f64(ax_box* b, const char* f, int l, int c) {
    box_check(b, AX_TAG_FLOAT, f, l, c);
    double v; memcpy(&v, b->payload, 8); return v;
}


ax_dec ax_unbox_dec(ax_box* b, const char* f, int l, int c) {
    box_check(b, AX_TAG_DEC, f, l, c);
    ax_dec v; memcpy(&v, b->payload, sizeof v); return v;
}


ax_str ax_unbox_str(ax_box* b, const char* f, int l, int c) {
    box_check(b, AX_TAG_STRING, f, l, c);
    ax_str v; memcpy(&v, b->payload, sizeof v); return v;
}

void* ax_unbox_ref(ax_box* b, uint32_t want, const char* f, int l, int c) {
    box_check(b, want, f, l, c);
    void* p; memcpy(&p, b->payload, sizeof p); return p;
}


int ax_unbox_bool(ax_box* b, const char* f, int l, int c) {
    box_check(b, AX_TAG_BOOL, f, l, c);
    uint8_t v; memcpy(&v, b->payload, 1); return v;
}

/* ================================================================ 整数 */
static int i64_add_ovf(int64_t a, int64_t b, int64_t* out) {
    if (b > 0 && a > INT64_MAX - b) return 1;
    if (b < 0 && a < INT64_MIN - b) return 1;
    *out = a + b;
    return 0;
}

static int i64_sub_ovf(int64_t a, int64_t b, int64_t* out) {
    if (b < 0 && a > INT64_MAX + b) return 1;
    if (b > 0 && a < INT64_MIN + b) return 1;
    *out = a - b;
    return 0;
}

static int i64_mul_ovf(int64_t a, int64_t b, int64_t* out) {
    if (a == 0 || b == 0) { *out = 0; return 0; }
    if (a == INT64_MIN || b == INT64_MIN) return 1;
    int64_t abs_a = a < 0 ? -a : a;
    int64_t abs_b = b < 0 ? -b : b;
    if (abs_a > INT64_MAX / abs_b) return 1;
    *out = a * b;
    return 0;
}

int64_t ax_add_i64(int64_t a, int64_t b, const char* f, int l, int c) {
    int64_t r;
    if (i64_add_ovf(a, b, &r))
        ax_trap(R_OVERFLOW, f, l, c, "%" PRId64 " + %" PRId64, a, b);
    return r;
}

int64_t ax_sub_i64(int64_t a, int64_t b, const char* f, int l, int c) {
    int64_t r;
    if (i64_sub_ovf(a, b, &r))
        ax_trap(R_OVERFLOW, f, l, c, "%" PRId64 " - %" PRId64, a, b);
    return r;
}

int64_t ax_mul_i64(int64_t a, int64_t b, const char* f, int l, int c) {
    int64_t r;
    if (i64_mul_ovf(a, b, &r))
        ax_trap(R_OVERFLOW, f, l, c, "%" PRId64 " * %" PRId64, a, b);
    return r;
}

int64_t ax_div_i64(int64_t a, int64_t b, const char* f, int l, int c) {
    if (b == 0) ax_trap(R_DIVZERO, f, l, c, "%" PRId64 " / 0", a);
    if (a == INT64_MIN && b == -1)
        ax_trap(R_OVERFLOW, f, l, c, "INT64_MIN / -1");
    return a / b;
}

int64_t ax_mod_i64(int64_t a, int64_t b, const char* f, int l, int c) {
    if (b == 0) ax_trap(R_DIVZERO, f, l, c, "%" PRId64 " %% 0", a);
    if (a == INT64_MIN && b == -1) return 0;
    return a % b;
}

int64_t ax_shl_i64(int64_t a, int64_t b, const char* f, int l, int c) {
    if (b < 0 || b >= 64) ax_trap(R_SHIFT, f, l, c, "shift %" PRId64, b);
    return (int64_t)((uint64_t)a << (unsigned)b);
}

int64_t ax_shr_i64(int64_t a, int64_t b, const char* f, int l, int c) {
    if (b < 0 || b >= 64) ax_trap(R_SHIFT, f, l, c, "shift %" PRId64, b);
    return a >> (unsigned)b;
}

int64_t ax_neg_i64(int64_t a, const char* f, int l, int c) {
    if (a == INT64_MIN) ax_trap(R_OVERFLOW, f, l, c, "-INT64_MIN");
    return -a;
}

int64_t ax_narrow(int64_t v, int bits, int is_signed, const char* f, int l, int c) {
    if (is_signed) {
        int64_t lo = -((int64_t)1 << (bits - 1));
        int64_t hi = ((int64_t)1 << (bits - 1)) - 1;
        if (v < lo || v > hi)
            ax_trap(R_CONVERT, f, l, c, "%" PRId64 " 超出 int%d 范围", v, bits);
    } else {
        /* bits==64 时 `1 << 64` 是 UB（x86 移位量取模 → 1），必须特判 */
        uint64_t hi = (bits >= 64) ? UINT64_MAX : (((uint64_t)1 << bits) - 1);
        if (v < 0 || (uint64_t)v > hi)
            ax_trap(R_CONVERT, f, l, c, "%" PRId64 " 超出 uint%d 范围", v, bits);
    }
    return v;
}

static void f_check(double r, const char* f, int l, int c) {
    if (!isfinite(r)) ax_trap(R_FLOAT, f, l, c, "float 结果不是有限值");
}

double ax_fadd(double a, double b) { double r = a + b; f_check(r, "<runtime>", 0, 0); return r; }
double ax_fsub(double a, double b) { double r = a - b; f_check(r, "<runtime>", 0, 0); return r; }
double ax_fmul(double a, double b) { double r = a * b; f_check(r, "<runtime>", 0, 0); return r; }

double ax_fdiv(double a, double b, const char* f, int l, int c) {
    double r = a / b;
    f_check(r, f, l, c);
    return r;
}

/* ================================================================ 标准库 */

/* 数组原地反转，对标 Go slices.Reverse。data 指向 ax_arr.data，len 为元素个数，esz 为元素字节大小。 */
void ax_arr_reverse(void* data, int64_t len, int64_t esz) {
    if (len <= 1) return;
    char* d = (char*)data;
    int64_t i = 0, j = len - 1;
    while (i < j) {
        for (int64_t k = 0; k < esz; k++) {
            char tmp = d[i * esz + k];
            d[i * esz + k] = d[j * esz + k];
            d[j * esz + k] = tmp;
        }
        i++;
        j--;
    }
}

/* 数组深拷贝，返回独立副本（对标 clone 语义，原数组不受影响） */

/* 数组深拷贝，返回独立副本（对标 clone 语义，原数组不受影响） */
ax_arr ax_arr_clone(const ax_arr* a, int64_t esz) {
    ax_arr r;
    r.len = a->len;
    r.cap = a->len;
    if (a->len <= 0) { r.data = NULL; return r; }
    r.data = ax_alloc((size_t)(a->len * esz));
    if (a->data != NULL) memcpy(r.data, a->data, (size_t)(a->len * esz));
    return r;
}

/* 在索引 i 处插入元素 v，后续元素后移（对标 slices.Insert） */

/* 在索引 i 处插入元素 v，后续元素后移（对标 slices.Insert） */
void ax_arr_insert(ax_arr* a, int64_t i, const void* v, int64_t esz, const char* f, int l, int c) {
    if (i < 0 || i > a->len)
        ax_trap(R_INDEX, f, l, c, "insert index %" PRId64 ", len %" PRId64, i, a->len);
    if (a->len >= a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        void* nd = ax_alloc(cap * esz);
        if (a->len > 0) memcpy(nd, a->data, (size_t)(a->len * esz));
        if (a->data) ax_free(a->data);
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

/* 用指定值 v 填充所有元素 */

/* 用指定值 v 填充所有元素 */
void ax_arr_fill(ax_arr* a, const void* v, int64_t esz) {
    for (int64_t i = 0; i < a->len; i++)
        memcpy((uint8_t*)a->data + i * esz, v, (size_t)esz);
}

/* 调整长度为 n，不足时零初始化新增元素，超出时截断 */

/* 调整长度为 n，不足时零初始化新增元素，超出时截断 */
void ax_arr_resize(ax_arr* a, int64_t n, int64_t esz) {
    if (n < 0) n = 0;
    if (n > a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        while (cap < n) cap *= 2;
        void* nd = ax_alloc(cap * esz);
        if (a->len > 0 && a->data != NULL) memcpy(nd, a->data, (size_t)(a->len * esz));
        if (a->data) ax_free(a->data);
        a->data = nd;
        a->cap = cap;
    }
    if (n > a->len && a->data != NULL)
        memset((uint8_t*)a->data + a->len * esz, 0, (size_t)((n - a->len) * esz));
    a->len = n;
}

/* 数组合并：将 b 的所有元素追加到 a 末尾 */

/* 数组合并：将 b 的所有元素追加到 a 末尾 */
void ax_arr_merge(ax_arr* a, const ax_arr* b, int64_t esz) {
    if (b->len <= 0) return;
    int64_t need = a->len + b->len;
    if (need > a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        while (cap < need) cap *= 2;
        void* nd = ax_alloc(cap * esz);
        if (a->len > 0 && a->data != NULL) memcpy(nd, a->data, (size_t)(a->len * esz));
        if (a->data) ax_free(a->data);
        a->data = nd;
        a->cap = cap;
    }
    memcpy((uint8_t*)a->data + a->len * esz, b->data, (size_t)(b->len * esz));
    a->len = need;
}


/* int[] 聚合：求最小值，空数组返回 0 */
int64_t ax_arr_min_int(const int64_t* data, int64_t len) {
    if (len <= 0) return 0;
    int64_t m = data[0];
    for (int64_t i = 1; i < len; i++) if (data[i] < m) m = data[i];
    return m;
}

/* int[] 聚合：求最大值，空数组返回 0 */
int64_t ax_arr_max_int(const int64_t* data, int64_t len) {
    if (len <= 0) return 0;
    int64_t m = data[0];
    for (int64_t i = 1; i < len; i++) if (data[i] > m) m = data[i];
    return m;
}

/* int[] 聚合：求和，空数组返回 0 */
int64_t ax_arr_sum_int(const int64_t* data, int64_t len) {
    int64_t s = 0;
    for (int64_t i = 0; i < len; i++) s += data[i];
    return s;
}

/* float[] 聚合：求最小值，空数组返回 0 */
double ax_arr_min_float(const double* data, int64_t len) {
    if (len <= 0) return 0.0;
    double m = data[0];
    for (int64_t i = 1; i < len; i++) if (data[i] < m) m = data[i];
    return m;
}

/* float[] 聚合：求最大值，空数组返回 0 */
double ax_arr_max_float(const double* data, int64_t len) {
    if (len <= 0) return 0.0;
    double m = data[0];
    for (int64_t i = 1; i < len; i++) if (data[i] > m) m = data[i];
    return m;
}

/* float[] 聚合：求和，空数组返回 0 */
double ax_arr_sum_float(const double* data, int64_t len) {
    double s = 0.0;
    for (int64_t i = 0; i < len; i++) s += data[i];
    return s;
}

/* ---------------- csv 模块（对标 Go encoding/csv） ----------------
 * Reader/Writer 对标 Go io.Reader/io.Writer，在 axlang 中均为 File 句柄（ax_file*）。
 * 简化实现：按 '\n' 分行，每行按 ',' 分字段；不处理引号转义与换行字段。 */
/* ================================================================ 线程 */
#ifdef AX_FREESTANDING
/* 裸机：无线程原语（ax_thread_create 仅 std.sync/thread 引用，
 * 裸机运行时子集不含 sync 模块，此桩仅为链接兜底，返回 NULL 触发 R100）。 */
struct ax_thread {
    int unused;
};

ax_thread* ax_thread_create(void (*func)(void*), void* arg) {
    (void)func;
    (void)arg;
    return (ax_thread*)0;
}
#else
/* Hosted 模式：线程实现由 axrt_sync.c 提供（ax_thread_create/join 等）。
 * axrt_core.c 不再在此定义，避免与 axrt_sync.c 重复定义导致链接器
 * “重复定义”错误（Error 5）。hosted 下 axrt_sync.c 会随 axrt_*.c 一起
 * 被 rt_obj_files_recursive 收集并编译链接。 */
#endif

/* ================================================================
 * slices ax_arr 包装器（对标 Go slices，ax_arr 形式，供 ax 标准库调用）
 * ================================================================ */

int ax_std_slice_contains_int(ax_arr s, int64_t x) {
    return ax_slice_contains_int((const int64_t*)s.data, s.len, x);
}

int ax_std_slice_contains_string(ax_arr s, ax_str x) {
    return ax_slice_contains_string((const ax_str*)s.data, s.len, x);
}

int64_t ax_std_slice_index_int(ax_arr s, int64_t x) {
    return ax_slice_index_int((const int64_t*)s.data, s.len, x);
}

int64_t ax_std_slice_index_string(ax_arr s, ax_str x) {
    return ax_slice_index_string((const ax_str*)s.data, s.len, x);
}

void ax_std_slice_reverse_int(ax_arr* s) {
    ax_arr_reverse(s->data, s->len, sizeof(int64_t));
}

void ax_std_slice_reverse_str(ax_arr* s) {
    ax_arr_reverse(s->data, s->len, sizeof(ax_str));
}

ax_arr ax_std_slice_clone_int(ax_arr s) {
    return ax_arr_clone(&s, sizeof(int64_t));
}

ax_arr ax_std_slice_clone_str(ax_arr s) {
    return ax_arr_clone(&s, sizeof(ax_str));
}

void ax_std_slice_fill_int(ax_arr* s, int64_t v) {
    ax_arr_fill(s, &v, sizeof(int64_t));
}

void ax_std_slice_fill_str(ax_arr* s, ax_str v) {
    ax_arr_fill(s, &v, sizeof(ax_str));
}

void ax_std_slice_insert_int(ax_arr* s, int64_t i, int64_t v) {
    ax_arr_insert(s, i, &v, sizeof(int64_t), "<runtime>", 0, 0);
}

void ax_std_slice_insert_str(ax_arr* s, int64_t i, ax_str v) {
    ax_arr_insert(s, i, &v, sizeof(ax_str), "<runtime>", 0, 0);
}

void ax_std_slice_delete_range_int(ax_arr* s, int64_t i, int64_t j) {
    ax_arr_delete_range(s, i, j, sizeof(int64_t), "<runtime>", 0, 0);
}

void ax_std_slice_delete_range_str(ax_arr* s, int64_t i, int64_t j) {
    ax_arr_delete_range(s, i, j, sizeof(ax_str), "<runtime>", 0, 0);
}

int64_t ax_std_slice_min_int(ax_arr s) {
    return ax_arr_min_int((const int64_t*)s.data, s.len);
}

int64_t ax_std_slice_max_int(ax_arr s) {
    return ax_arr_max_int((const int64_t*)s.data, s.len);
}

int64_t ax_std_slice_sum_int(ax_arr s) {
    return ax_arr_sum_int((const int64_t*)s.data, s.len);
}

double ax_std_slice_min_float(ax_arr s) {
    return ax_arr_min_float((const double*)s.data, s.len);
}

double ax_std_slice_max_float(ax_arr s) {
    return ax_arr_max_float((const double*)s.data, s.len);
}

double ax_std_slice_sum_float(ax_arr s) {
    return ax_arr_sum_float((const double*)s.data, s.len);
}

/* ================================================================
 * base64（对标 Go encoding/base64，RFC 4648 标准编码，无换行）
 * ================================================================ */

static const char base64_table[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

static int base64_val(char c) {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '0' && c <= '9') return c - '0' + 52;
    if (c == '+') return 62;
    if (c == '/') return 63;
    return -1;
}

ax_str ax_base64_encode(ax_arr input) {
    const int64_t* data = (const int64_t*)input.data;
    int64_t len = input.len;
    int64_t out_len = ((len + 2) / 3) * 4;
    uint8_t* out = (uint8_t*)ax_alloc(out_len + 1);
    int64_t j = 0;
    for (int64_t i = 0; i < len; i += 3) {
        uint32_t octet = 0;
        octet |= (uint32_t)(data[i] & 0xFF) << 16;
        if (i + 1 < len) octet |= (uint32_t)(data[i + 1] & 0xFF) << 8;
        if (i + 2 < len) octet |= (uint32_t)(data[i + 2] & 0xFF);
        out[j++] = (uint8_t)base64_table[(octet >> 18) & 0x3F];
        out[j++] = (uint8_t)base64_table[(octet >> 12) & 0x3F];
        out[j++] = (i + 1 < len) ? (uint8_t)base64_table[(octet >> 6) & 0x3F] : (uint8_t)'=';
        out[j++] = (i + 2 < len) ? (uint8_t)base64_table[octet & 0x3F] : (uint8_t)'=';
    }
    out[j] = 0;
    ax_str_owned_remember(out, j);
    ax_str s = ax_str_from_bytes(out, j);
    return s;
}

ax_arr ax_base64_decode(ax_str input) {
    int64_t len = ax_str_len(input);
    int64_t out_cap = (len * 3) / 4 + 1;
    int64_t* out = (int64_t*)ax_alloc((out_cap > 0 ? out_cap : 1) * (int64_t)sizeof(int64_t));
    int64_t j = 0;
    uint32_t buf = 0;
    int bits = 0;
    for (int64_t i = 0; i < len; i++) {
        int v = base64_val((char)ax_str_data(input)[i]);
        if (v < 0) continue;
        buf = (buf << 6) | (uint32_t)v;
        bits += 6;
        if (bits >= 8) {
            bits -= 8;
            out[j++] = (int64_t)((buf >> bits) & 0xFF);
        }
    }
    ax_arr a; a.data = out; a.len = j; a.cap = j;
    return a;
}

/* ================================================================
 * hex（对标 Go encoding/hex，小写十六进制）
 * ================================================================ */

static const char hex_chars[] = "0123456789abcdef";

static int hex_val(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

ax_str ax_hex_encode(ax_arr input) {
    const int64_t* data = (const int64_t*)input.data;
    int64_t len = input.len;
    uint8_t* out = (uint8_t*)ax_alloc(len * 2 + 1);
    for (int64_t i = 0; i < len; i++) {
        uint8_t b = (uint8_t)(data[i] & 0xFF);
        out[i * 2] = (uint8_t)hex_chars[(b >> 4) & 0x0F];
        out[i * 2 + 1] = (uint8_t)hex_chars[b & 0x0F];
    }
    out[len * 2] = 0;
    ax_str_owned_remember(out, len * 2);
    ax_str s = ax_str_from_bytes(out, len * 2);
    return s;
}

ax_arr ax_hex_decode(ax_str input) {
    int64_t len = ax_str_len(input);
    if (len % 2 != 0 || len == 0) {
        ax_arr a; a.data = NULL; a.len = 0; a.cap = 0;
        return a;
    }
    int64_t out_len = len / 2;
    int64_t* out = (int64_t*)ax_alloc(out_len * (int64_t)sizeof(int64_t));
    int64_t j = 0;
    for (int64_t i = 0; i < len; i += 2) {
        int hi = hex_val((char)ax_str_data(input)[i]);
        int lo = hex_val((char)ax_str_data(input)[i + 1]);
        if (hi < 0 || lo < 0) {
            ax_arr a; a.data = out; a.len = j; a.cap = j;
            return a;
        }
        out[j++] = (int64_t)((hi << 4) | lo);
    }
    ax_arr a; a.data = out; a.len = j; a.cap = j;
    return a;
}

/* ================================================================
 * encoding/base32（对标 Go encoding/base32，RFC 4648 标准 Base32 编码，无换行）
 * ================================================================ */

/* Base32 字母表：A-Z2-7（RFC 4648，大写，不含易混淆字符 0,1,8,9） */
static const char base32_table[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/* 将 Base32 字符映射回 5-bit 值，解码时不区分大小写；无效字符返回 -1 */
static int base32_val(char c) {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '2' && c <= '7') return c - '2' + 26;
    return -1;
}

/* Base32 标准编码（RFC 4648）：输入原始字节，输出 Base32 字符串。
 * 每 5 字节（40 位）输出 8 个字符；不足 5 字节的尾组按位补零后输出，
 * 并用 '=' 填充使总长度为 8 的倍数。 */
ax_str ax_std_encoding_base32_encode(ax_arr input) {
    const int64_t* data = (const int64_t*)input.data;
    int64_t len = input.len;
    /* 输出长度：ceiling(len / 5) * 8，始终为 8 的倍数 */
    int64_t out_len = ((len + 4) / 5) * 8;
    uint8_t* out = (uint8_t*)ax_alloc(out_len + 1);
    int64_t j = 0;
    uint64_t buffer = 0;
    int bits = 0;
    for (int64_t i = 0; i < len; i++) {
        buffer = (buffer << 8) | (uint64_t)(data[i] & 0xFF);
        bits += 8;
        while (bits >= 5) {
            bits -= 5;
            out[j++] = (uint8_t)base32_table[(buffer >> bits) & 0x1F];
        }
        /* 清除已输出的位，避免残留干扰后续字节 */
        buffer &= (1ULL << bits) - 1;
    }
    /* 尾部剩余位数：左补零输出最后一个字符 */
    if (bits > 0) {
        out[j++] = (uint8_t)base32_table[(buffer << (5 - bits)) & 0x1F];
    }
    /* 用 '=' 填充至 8 的倍数 */
    while (j < out_len) {
        out[j++] = (uint8_t)'=';
    }
    out[j] = 0;
    ax_str_owned_remember(out, j);
    ax_str s = ax_str_from_bytes(out, j);
    return s;
}

/* Base32 标准解码：输入 Base32 字符串，输出原始字节。
 * 忽略 '=' 和无效字符，按 RFC 4648 不区分大小写解码。解码失败返回空数组。 */
ax_arr ax_std_encoding_base32_decode(ax_str input) {
    int64_t len = ax_str_len(input);
    int64_t out_cap = (len * 5) / 8 + 1;
    int64_t* out = (int64_t*)ax_alloc((out_cap > 0 ? out_cap : 1) * (int64_t)sizeof(int64_t));
    int64_t j = 0;
    uint64_t buffer = 0;
    int bits = 0;
    for (int64_t i = 0; i < len; i++) {
        char c = (char)ax_str_data(input)[i];
        if (c == '=') continue;
        int v = base32_val(c);
        if (v < 0) continue;
        buffer = (buffer << 5) | (uint64_t)v;
        bits += 5;
        if (bits >= 8) {
            bits -= 8;
            out[j++] = (int64_t)((buffer >> bits) & 0xFF);
        }
        /* 清除已输出的位，避免残留干扰后续字符 */
        buffer &= (1ULL << bits) - 1;
    }
    ax_arr a; a.data = out; a.len = j; a.cap = j;
    return a;
}

/* ================================================================
 * crypto/md5（对标 Go crypto/md5，RFC 1321，标准 C11 实现）
 * ================================================================ */

#define MD5_DIGEST_LEN 16

typedef struct {
    uint32_t state[4];
    uint64_t count;
    uint8_t buffer[64];
} md5_ctx;

static uint32_t md5_rotate_left(uint32_t x, int n) {
    return (x << n) | (x >> (32 - n));
}

/* RFC 1321 圆函数 */
#define MD5_F(x, y, z) (((x) & (y)) | ((~(x)) & (z)))
#define MD5_G(x, y, z) (((x) & (z)) | ((y) & (~(z))))
#define MD5_H(x, y, z) ((x) ^ (y) ^ (z))
#define MD5_I(x, y, z) ((y) ^ ((x) | (~(z))))

#define MD5_FF(a, b, c, d, x, s, ac) { \
    (a) = md5_rotate_left((a) + MD5_F((b), (c), (d)) + (x) + (uint32_t)(ac), (s)) + (b); \
}
#define MD5_GG(a, b, c, d, x, s, ac) { \
    (a) = md5_rotate_left((a) + MD5_G((b), (c), (d)) + (x) + (uint32_t)(ac), (s)) + (b); \
}
#define MD5_HH(a, b, c, d, x, s, ac) { \
    (a) = md5_rotate_left((a) + MD5_H((b), (c), (d)) + (x) + (uint32_t)(ac), (s)) + (b); \
}
#define MD5_II(a, b, c, d, x, s, ac) { \
    (a) = md5_rotate_left((a) + MD5_I((b), (c), (d)) + (x) + (uint32_t)(ac), (s)) + (b); \
}

static void md5_transform(uint32_t state[4], const uint8_t block[64]) {
    uint32_t a = state[0], b = state[1], c = state[2], d = state[3];
    uint32_t x[16];
    for (int i = 0; i < 16; i++) {
        x[i] = ((uint32_t)block[i * 4]) |
               (((uint32_t)block[i * 4 + 1]) << 8) |
               (((uint32_t)block[i * 4 + 2]) << 16) |
               (((uint32_t)block[i * 4 + 3]) << 24);
    }

    /* Round 1 */
    MD5_FF(a, b, c, d, x[0],  7, 0xd76aa478);
    MD5_FF(d, a, b, c, x[1], 12, 0xe8c7b756);
    MD5_FF(c, d, a, b, x[2], 17, 0x242070db);
    MD5_FF(b, c, d, a, x[3], 22, 0xc1bdceee);
    MD5_FF(a, b, c, d, x[4],  7, 0xf57c0faf);
    MD5_FF(d, a, b, c, x[5], 12, 0x4787c62a);
    MD5_FF(c, d, a, b, x[6], 17, 0xa8304613);
    MD5_FF(b, c, d, a, x[7], 22, 0xfd469501);
    MD5_FF(a, b, c, d, x[8],  7, 0x698098d8);
    MD5_FF(d, a, b, c, x[9], 12, 0x8b44f7af);
    MD5_FF(c, d, a, b, x[10], 17, 0xffff5bb1);
    MD5_FF(b, c, d, a, x[11], 22, 0x895cd7be);
    MD5_FF(a, b, c, d, x[12],  7, 0x6b901122);
    MD5_FF(d, a, b, c, x[13], 12, 0xfd987193);
    MD5_FF(c, d, a, b, x[14], 17, 0xa679438e);
    MD5_FF(b, c, d, a, x[15], 22, 0x49b40821);

    /* Round 2 */
    MD5_GG(a, b, c, d, x[1],  5, 0xf61e2562);
    MD5_GG(d, a, b, c, x[6],  9, 0xc040b340);
    MD5_GG(c, d, a, b, x[11], 14, 0x265e5a51);
    MD5_GG(b, c, d, a, x[0], 20, 0xe9b6c7aa);
    MD5_GG(a, b, c, d, x[5],  5, 0xd62f105d);
    MD5_GG(d, a, b, c, x[10],  9, 0x02441453);
    MD5_GG(c, d, a, b, x[15], 14, 0xd8a1e681);
    MD5_GG(b, c, d, a, x[4], 20, 0xe7d3fbc8);
    MD5_GG(a, b, c, d, x[9],  5, 0x21e1cde6);
    MD5_GG(d, a, b, c, x[14],  9, 0xc33707d6);
    MD5_GG(c, d, a, b, x[3], 14, 0xf4d50d87);
    MD5_GG(b, c, d, a, x[8], 20, 0x455a14ed);
    MD5_GG(a, b, c, d, x[13],  5, 0xa9e3e905);
    MD5_GG(d, a, b, c, x[2],  9, 0xfcefa3f8);
    MD5_GG(c, d, a, b, x[7], 14, 0x676f02d9);
    MD5_GG(b, c, d, a, x[12], 20, 0x8d2a4c8a);

    /* Round 3 */
    MD5_HH(a, b, c, d, x[5],  4, 0xfffa3942);
    MD5_HH(d, a, b, c, x[8], 11, 0x8771f681);
    MD5_HH(c, d, a, b, x[11], 16, 0x6d9d6122);
    MD5_HH(b, c, d, a, x[14], 23, 0xfde5380c);
    MD5_HH(a, b, c, d, x[1],  4, 0xa4beea44);
    MD5_HH(d, a, b, c, x[4], 11, 0x4bdecfa9);
    MD5_HH(c, d, a, b, x[7], 16, 0xf6bb4b60);
    MD5_HH(b, c, d, a, x[10], 23, 0xbebfbc70);
    MD5_HH(a, b, c, d, x[13],  4, 0x289b7ec6);
    MD5_HH(d, a, b, c, x[0], 11, 0xeaa127fa);
    MD5_HH(c, d, a, b, x[3], 16, 0xd4ef3085);
    MD5_HH(b, c, d, a, x[6], 23, 0x04881d05);
    MD5_HH(a, b, c, d, x[9],  4, 0xd9d4d039);
    MD5_HH(d, a, b, c, x[12], 11, 0xe6db99e5);
    MD5_HH(c, d, a, b, x[15], 16, 0x1fa27cf8);
    MD5_HH(b, c, d, a, x[2], 23, 0xc4ac5665);

    /* Round 4 */
    MD5_II(a, b, c, d, x[0],  6, 0xf4292244);
    MD5_II(d, a, b, c, x[7], 10, 0x432aff97);
    MD5_II(c, d, a, b, x[14], 15, 0xab9423a7);
    MD5_II(b, c, d, a, x[5], 21, 0xfc93a039);
    MD5_II(a, b, c, d, x[12],  6, 0x655b59c3);
    MD5_II(d, a, b, c, x[3], 10, 0x8f0ccc92);
    MD5_II(c, d, a, b, x[10], 15, 0xffeff47d);
    MD5_II(b, c, d, a, x[1], 21, 0x85845dd1);
    MD5_II(a, b, c, d, x[8],  6, 0x6fa87e4f);
    MD5_II(d, a, b, c, x[15], 10, 0xfe2ce6e0);
    MD5_II(c, d, a, b, x[6], 15, 0xa3014314);
    MD5_II(b, c, d, a, x[13], 21, 0x4e0811a1);
    MD5_II(a, b, c, d, x[4],  6, 0xf7537e82);
    MD5_II(d, a, b, c, x[11], 10, 0xbd3af235);
    MD5_II(c, d, a, b, x[2], 15, 0x2ad7d2bb);
    MD5_II(b, c, d, a, x[9], 21, 0xeb86d391);

    state[0] += a; state[1] += b; state[2] += c; state[3] += d;
}

#undef MD5_F
#undef MD5_G
#undef MD5_H
#undef MD5_I
#undef MD5_FF
#undef MD5_GG
#undef MD5_HH
#undef MD5_II

static void md5_init(md5_ctx* ctx) {
    ctx->state[0] = 0x67452301;
    ctx->state[1] = 0xefcdab89;
    ctx->state[2] = 0x98badcfe;
    ctx->state[3] = 0x10325476;
    ctx->count = 0;
    memset(ctx->buffer, 0, 64);
}

static void md5_update(md5_ctx* ctx, const uint8_t* data, int64_t len) {
    int64_t i = 0;
    while (len > 0) {
        int64_t gap = 64 - (int64_t)(ctx->count & 63);
        if (len < gap) gap = len;
        memcpy(ctx->buffer + (ctx->count & 63), data + i, (size_t)gap);
        ctx->count += (uint64_t)gap;
        len -= gap;
        i += gap;
        if ((ctx->count & 63) == 0) {
            md5_transform(ctx->state, ctx->buffer);
        }
    }
}

static void md5_final(md5_ctx* ctx, uint8_t digest[16]) {
    uint64_t count = ctx->count;
    uint8_t pad[64];
    pad[0] = 0x80;
    memset(pad + 1, 0, 63);
    int64_t padlen = (count % 64 < 56) ? (55 - (int64_t)(count % 64)) : (119 - (int64_t)(count % 64));
    md5_update(ctx, pad, (int64_t)(padlen + 1));
    /* MD5 要求追加的是位长度（count 字节 = count*8 位），小端存储 */
    uint64_t bitlen = count * 8;
    uint8_t bits[8];
    for (int i = 0; i < 8; i++) bits[i] = (uint8_t)((bitlen >> (i * 8)) & 0xFF);
    md5_update(ctx, bits, 8);
    for (int i = 0; i < 4; i++) {
        digest[i * 4] = (uint8_t)(ctx->state[i] & 0xFF);
        digest[i * 4 + 1] = (uint8_t)((ctx->state[i] >> 8) & 0xFF);
        digest[i * 4 + 2] = (uint8_t)((ctx->state[i] >> 16) & 0xFF);
        digest[i * 4 + 3] = (uint8_t)((ctx->state[i] >> 24) & 0xFF);
    }
}

ax_arr ax_md5_sum(ax_arr data) {
    md5_ctx ctx;
    md5_init(&ctx);
    /* axlang int[] 元素为 int64_t，逐个取低 1 字节作为输入字节 */
    int64_t* int_data = (int64_t*)data.data;
    uint8_t* byte_buf = (uint8_t*)ax_alloc(data.len);
    for (int64_t i = 0; i < data.len; i++) {
        byte_buf[i] = (uint8_t)(int_data[i] & 0xFF);
    }
    md5_update(&ctx, (const uint8_t*)byte_buf, data.len);
    ax_free(byte_buf);
    uint8_t digest[MD5_DIGEST_LEN];
    md5_final(&ctx, digest);
    ax_arr a;
    /* 每个摘要字节存为一个 int64_t 元素（与 axlang int[] 布局一致） */
    a.data = ax_alloc(MD5_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < MD5_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = MD5_DIGEST_LEN;
    a.cap = MD5_DIGEST_LEN;
    return a;
}

/* MD5 字符串摘要：对标 Go crypto/md5，输入字符串直接计算摘要 */
ax_arr ax_md5_sum_string(ax_str s) {
    md5_ctx ctx;
    md5_init(&ctx);
    md5_update(&ctx, ax_str_data(s), ax_str_len(s));
    uint8_t digest[MD5_DIGEST_LEN];
    md5_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(MD5_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < MD5_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = MD5_DIGEST_LEN;
    a.cap = MD5_DIGEST_LEN;
    return a;
}

/* MD5 文件摘要：对标 Go crypto/md5，读取文件内容计算摘要 */
ax_arr ax_md5_sum_file(ax_str path) {
    ax_str content;
    if (ax_read_file(path, &content) != 0) {
        ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
    }
    md5_ctx ctx;
    md5_init(&ctx);
    md5_update(&ctx, ax_str_data(content), ax_str_len(content));
    uint8_t digest[MD5_DIGEST_LEN];
    md5_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(MD5_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < MD5_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = MD5_DIGEST_LEN;
    a.cap = MD5_DIGEST_LEN;
    return a;
}

/* ================================================================
 * crypto/sha1（对标 Go crypto/sha1，RFC 3174，标准 C11 实现）
 * ================================================================ */

#define SHA1_DIGEST_LEN 20

typedef struct {
    uint32_t state[5];
    uint64_t count;
    uint8_t buffer[64];
} sha1_ctx;

static uint32_t sha1_rotate_left(uint32_t x, int n) {
    return (x << n) | (x >> (32 - n));
}

static void sha1_transform(uint32_t state[5], const uint8_t block[64]) {
    uint32_t w[80];
    for (int i = 0; i < 16; i++) {
        w[i] = (uint32_t)block[i * 4] << 24 |
               (uint32_t)block[i * 4 + 1] << 16 |
               (uint32_t)block[i * 4 + 2] << 8 |
               (uint32_t)block[i * 4 + 3];
    }
    for (int i = 16; i < 80; i++) {
        w[i] = sha1_rotate_left(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
    }
    uint32_t a = state[0], b = state[1], c = state[2], d = state[3], e = state[4];
    for (int i = 0; i < 20; i++) {
        uint32_t f = (b & c) | ((~b) & d);
        uint32_t k = 0x5A827999;
        uint32_t t = sha1_rotate_left(a, 5) + f + e + k + w[i];
        e = d; d = c; c = sha1_rotate_left(b, 30); b = a; a = t;
    }
    for (int i = 20; i < 40; i++) {
        uint32_t f = b ^ c ^ d;
        uint32_t k = 0x6ED9EBA1;
        uint32_t t = sha1_rotate_left(a, 5) + f + e + k + w[i];
        e = d; d = c; c = sha1_rotate_left(b, 30); b = a; a = t;
    }
    for (int i = 40; i < 60; i++) {
        uint32_t f = (b & c) | (b & d) | (c & d);
        uint32_t k = 0x8F1BBCDC;
        uint32_t t = sha1_rotate_left(a, 5) + f + e + k + w[i];
        e = d; d = c; c = sha1_rotate_left(b, 30); b = a; a = t;
    }
    for (int i = 60; i < 80; i++) {
        uint32_t f = b ^ c ^ d;
        uint32_t k = 0xCA62C1D6;
        uint32_t t = sha1_rotate_left(a, 5) + f + e + k + w[i];
        e = d; d = c; c = sha1_rotate_left(b, 30); b = a; a = t;
    }
    state[0] += a; state[1] += b; state[2] += c; state[3] += d; state[4] += e;
}

static void sha1_init(sha1_ctx* ctx) {
    ctx->state[0] = 0x67452301;
    ctx->state[1] = 0xEFCDAB89;
    ctx->state[2] = 0x98BADCFE;
    ctx->state[3] = 0x10325476;
    ctx->state[4] = 0xC3D2E1F0;
    ctx->count = 0;
    memset(ctx->buffer, 0, 64);
}

static void sha1_update(sha1_ctx* ctx, const uint8_t* data, int64_t len) {
    int64_t i = 0;
    while (len > 0) {
        int64_t gap = 64 - (int64_t)(ctx->count & 63);
        if (len < gap) gap = len;
        memcpy(ctx->buffer + (ctx->count & 63), data + i, (size_t)gap);
        ctx->count += (uint64_t)gap;
        len -= gap;
        i += gap;
        if ((ctx->count & 63) == 0) {
            sha1_transform(ctx->state, ctx->buffer);
        }
    }
}

static void sha1_final(sha1_ctx* ctx, uint8_t digest[20]) {
    uint64_t count = ctx->count;
    uint8_t pad[64];
    pad[0] = 0x80;
    memset(pad + 1, 0, 63);
    int64_t padlen = (count % 64 < 56) ? (55 - (int64_t)(count % 64)) : (119 - (int64_t)(count % 64));
    sha1_update(ctx, pad, (int64_t)(padlen + 1));
    /* SHA-1 要求位长度大端存储（RFC 3174） */
    uint64_t bitlen = count * 8;
    uint8_t bits[8];
    for (int i = 0; i < 8; i++) bits[7 - i] = (uint8_t)((bitlen >> (i * 8)) & 0xFF);
    sha1_update(ctx, bits, 8);
    for (int i = 0; i < 5; i++) {
        digest[i * 4] = (uint8_t)(ctx->state[i] >> 24);
        digest[i * 4 + 1] = (uint8_t)((ctx->state[i] >> 16) & 0xFF);
        digest[i * 4 + 2] = (uint8_t)((ctx->state[i] >> 8) & 0xFF);
        digest[i * 4 + 3] = (uint8_t)(ctx->state[i] & 0xFF);
    }
}

ax_arr ax_sha1_sum(ax_arr data) {
    sha1_ctx ctx;
    sha1_init(&ctx);
    int64_t* int_data = (int64_t*)data.data;
    uint8_t* byte_buf = (uint8_t*)ax_alloc(data.len);
    for (int64_t i = 0; i < data.len; i++) {
        byte_buf[i] = (uint8_t)(int_data[i] & 0xFF);
    }
    sha1_update(&ctx, (const uint8_t*)byte_buf, data.len);
    ax_free(byte_buf);
    uint8_t digest[SHA1_DIGEST_LEN];
    sha1_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA1_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA1_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA1_DIGEST_LEN;
    a.cap = SHA1_DIGEST_LEN;
    return a;
}

/* ================================================================
 * crypto/sha256（对标 Go crypto/sha256，FIPS 180-4，标准 C11 实现）
 * ================================================================ */

#define SHA256_DIGEST_LEN 32

static const uint32_t sha256_k[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
};

typedef struct {
    uint32_t state[8];
    uint64_t count;
    uint8_t buffer[64];
} sha256_ctx;

static uint32_t sha256_rotr(uint32_t x, int n) {
    return (x >> n) | (x << (32 - n));
}

static void sha256_transform(uint32_t state[8], const uint8_t block[64]) {
    uint32_t w[64];
    for (int i = 0; i < 16; i++) {
        w[i] = (uint32_t)block[i * 4] << 24 |
               (uint32_t)block[i * 4 + 1] << 16 |
               (uint32_t)block[i * 4 + 2] << 8 |
               (uint32_t)block[i * 4 + 3];
    }
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = sha256_rotr(w[i - 15], 7) ^ sha256_rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = sha256_rotr(w[i - 2], 17) ^ sha256_rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t a = state[0], b = state[1], c = state[2], d = state[3];
    uint32_t e = state[4], f = state[5], g = state[6], h = state[7];
    for (int i = 0; i < 64; i++) {
        uint32_t s1 = sha256_rotr(e, 6) ^ sha256_rotr(e, 11) ^ sha256_rotr(e, 25);
        uint32_t ch = (e & f) ^ ((~e) & g);
        uint32_t temp1 = h + s1 + ch + sha256_k[i] + w[i];
        uint32_t s0 = sha256_rotr(a, 2) ^ sha256_rotr(a, 13) ^ sha256_rotr(a, 22);
        uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t temp2 = s0 + maj;
        h = g; g = f; f = e; e = d + temp1;
        d = c; c = b; b = a; a = temp1 + temp2;
    }
    state[0] += a; state[1] += b; state[2] += c; state[3] += d;
    state[4] += e; state[5] += f; state[6] += g; state[7] += h;
}

static void sha256_init(sha256_ctx* ctx) {
    ctx->state[0] = 0x6a09e667; ctx->state[1] = 0xbb67ae85;
    ctx->state[2] = 0x3c6ef372; ctx->state[3] = 0xa54ff53a;
    ctx->state[4] = 0x510e527f; ctx->state[5] = 0x9b05688c;
    ctx->state[6] = 0x1f83d9ab; ctx->state[7] = 0x5be0cd19;
    ctx->count = 0;
    memset(ctx->buffer, 0, 64);
}

static void sha256_update(sha256_ctx* ctx, const uint8_t* data, int64_t len) {
    int64_t i = 0;
    while (len > 0) {
        int64_t gap = 64 - (int64_t)(ctx->count & 63);
        if (len < gap) gap = len;
        memcpy(ctx->buffer + (ctx->count & 63), data + i, (size_t)gap);
        ctx->count += (uint64_t)gap;
        len -= gap;
        i += gap;
        if ((ctx->count & 63) == 0) {
            sha256_transform(ctx->state, ctx->buffer);
        }
    }
}

static void sha256_final(sha256_ctx* ctx, uint8_t digest[32]) {
    uint64_t count = ctx->count;
    uint8_t pad[64];
    pad[0] = 0x80;
    memset(pad + 1, 0, 63);
    int64_t padlen = (count % 64 < 56) ? (55 - (int64_t)(count % 64)) : (119 - (int64_t)(count % 64));
    sha256_update(ctx, pad, (int64_t)(padlen + 1));
    /* SHA-256 要求位长度大端存储（FIPS 180-4） */
    uint64_t bitlen = count * 8;
    uint8_t bits[8];
    for (int i = 0; i < 8; i++) bits[7 - i] = (uint8_t)((bitlen >> (i * 8)) & 0xFF);
    sha256_update(ctx, bits, 8);
    for (int i = 0; i < 8; i++) {
        digest[i * 4] = (uint8_t)(ctx->state[i] >> 24);
        digest[i * 4 + 1] = (uint8_t)((ctx->state[i] >> 16) & 0xFF);
        digest[i * 4 + 2] = (uint8_t)((ctx->state[i] >> 8) & 0xFF);
        digest[i * 4 + 3] = (uint8_t)(ctx->state[i] & 0xFF);
    }
}

ax_arr ax_sha256_sum(ax_arr data) {
    sha256_ctx ctx;
    sha256_init(&ctx);
    int64_t* int_data = (int64_t*)data.data;
    uint8_t* byte_buf = (uint8_t*)ax_alloc(data.len);
    for (int64_t i = 0; i < data.len; i++) {
        byte_buf[i] = (uint8_t)(int_data[i] & 0xFF);
    }
    sha256_update(&ctx, (const uint8_t*)byte_buf, data.len);
    ax_free(byte_buf);
    uint8_t digest[SHA256_DIGEST_LEN];
    sha256_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA256_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA256_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA256_DIGEST_LEN;
    a.cap = SHA256_DIGEST_LEN;
    return a;
}

/* SHA-1 字符串摘要：对标 Go crypto/sha1 */
ax_arr ax_sha1_sum_string(ax_str s) {
    sha1_ctx ctx;
    sha1_init(&ctx);
    sha1_update(&ctx, ax_str_data(s), ax_str_len(s));
    uint8_t digest[SHA1_DIGEST_LEN];
    sha1_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA1_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA1_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA1_DIGEST_LEN;
    a.cap = SHA1_DIGEST_LEN;
    return a;
}

/* SHA-1 文件摘要：对标 Go crypto/sha1 */
ax_arr ax_sha1_sum_file(ax_str path) {
    ax_str content;
    if (ax_read_file(path, &content) != 0) {
        ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
    }
    sha1_ctx ctx;
    sha1_init(&ctx);
    sha1_update(&ctx, ax_str_data(content), ax_str_len(content));
    uint8_t digest[SHA1_DIGEST_LEN];
    sha1_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA1_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA1_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA1_DIGEST_LEN;
    a.cap = SHA1_DIGEST_LEN;
    return a;
}

/* SHA-256 字符串摘要：对标 Go crypto/sha256 */
ax_arr ax_sha256_sum_string(ax_str s) {
    sha256_ctx ctx;
    sha256_init(&ctx);
    sha256_update(&ctx, ax_str_data(s), ax_str_len(s));
    uint8_t digest[SHA256_DIGEST_LEN];
    sha256_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA256_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA256_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA256_DIGEST_LEN;
    a.cap = SHA256_DIGEST_LEN;
    return a;
}

/* SHA-256 文件摘要：对标 Go crypto/sha256 */
ax_arr ax_sha256_sum_file(ax_str path) {
    ax_str content;
    if (ax_read_file(path, &content) != 0) {
        ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
    }
    sha256_ctx ctx;
    sha256_init(&ctx);
    sha256_update(&ctx, ax_str_data(content), ax_str_len(content));
    uint8_t digest[SHA256_DIGEST_LEN];
    sha256_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA256_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA256_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA256_DIGEST_LEN;
    a.cap = SHA256_DIGEST_LEN;
    return a;
}

/* ================================================================
 * encoding/xml 子模块（对标 Go encoding/xml，纯 C11 实现）
 *
 * 值域映射（与 axrt_json.c 一致）：
 *   object → ax_map（string → ax_box*）   array → ax_arr（元素 ax_box*）
 *   string → tag 14（payload ax_str）     int   → tag 2
 *   float  → tag 6                        bool  → tag 1
 *   null   → ax_box* 为 NULL
 *
 * marshal：object/标量 → XML 字符串
 * unmarshal：XML 字符串 → object（仅支持一层级对象，键为标签名，值为文本内容）
 * ================================================================ */

/* XML 转义：& < > " ' */
static void xml_escape(ax_sb* out, ax_str s) {
    /* 直接取形参字段：ax_str_data 按值传参返回的是临时副本栈帧地址，
     * 循环里反复调用既低效又易被后续调用覆盖。 */
    const uint8_t* d = ax_str_is_heap(s) ? s.heap
        : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
    ax_sb_push_cstr(out, "\"");
    for (int64_t i = 0; i < ax_str_len(s); i++) {
        unsigned char c = d[i];
        switch (c) {
        case '&':  ax_sb_push_cstr(out, "&amp;"); break;
        case '<':  ax_sb_push_cstr(out, "&lt;");  break;
        case '>':  ax_sb_push_cstr(out, "&gt;");  break;
        case '"':  ax_sb_push_cstr(out, "&quot;"); break;
        case '\'': ax_sb_push_cstr(out, "&apos;"); break;
        default:
            if (c < 0x20) {
                char b[8];
                int n = sprintf(b, "&#x%02X;", (unsigned)c);
                ax_sb_push_cstr(out, b);
            } else {
                ax_sb_push_byte(out, d[i]);
            }
        }
    }
    ax_sb_push_cstr(out, "\"");
}

/* 递归序列化 ax_box 为 XML */
static void xml_marshal_box(const ax_box* b, ax_sb* out, const char* tag) {
    if (b == NULL) {
        if (tag) { ax_sb_push_cstr(out, "<"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, "></"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        else { ax_sb_push_cstr(out, "<null/>"); }
        return;
    }

    /* 标量 */
    if (b->tag == AX_TAG_BOOL) {
        int v = *(const int*)b->payload;
        if (tag) { ax_sb_push_cstr(out, "<"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        ax_sb_push_cstr(out, v ? "true" : "false");
        if (tag) { ax_sb_push_cstr(out, "</"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        return;
    }
    if (b->tag == AX_TAG_INT) {
        if (tag) { ax_sb_push_cstr(out, "<"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        ax_sb_push_int(out, *(const int64_t*)b->payload);
        if (tag) { ax_sb_push_cstr(out, "</"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        return;
    }
    if (b->tag == AX_TAG_FLOAT) {
        if (tag) { ax_sb_push_cstr(out, "<"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        ax_sb_push_f64(out, *(const double*)b->payload);
        if (tag) { ax_sb_push_cstr(out, "</"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        return;
    }
    if (b->tag == AX_TAG_STRING) {
        if (tag) { ax_sb_push_cstr(out, "<"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        xml_escape(out, *(const ax_str*)b->payload);
        if (tag) { ax_sb_push_cstr(out, "</"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
        return;
    }

    /* 对象：ax_map（size == sizeof(ax_map)） */
    if (b->size == (int64_t)sizeof(ax_map)) {
        const ax_map* m = (const ax_map*)b->payload;
        for (int64_t i = 0; i < m->len; i++) {
            ax_str* key = (ax_str*)m->entries[i].k;
            /* 值类型由 map 的 value 类型决定；tag==0 表示 boxed object，*v 为 ax_box*；
               否则按原始值类型读取（map<string,int> 等） */
            char kbuf[256];
            int64_t klen = ax_str_len(*key) < (int64_t)sizeof(kbuf) - 1 ? ax_str_len(*key) : (int64_t)sizeof(kbuf) - 1;
            memcpy(kbuf, ax_str_data(*key), (size_t)klen);
            kbuf[klen] = '\0';
            if (b->tag == 0) {
                /* boxed object 值：*v 为 ax_box* */
                ax_box* val = *(ax_box* const*)m->entries[i].v;
                xml_marshal_box(val, out, kbuf);
            } else if (b->tag >= 50 && b->tag <= 54) {
                /* map 值是 ax_arr 结构体（如 map<string,int[]>），按 sizeof(ax_arr) 步长读取，
                   构造临时 box（tag = outer_tag - 30，即 20-24）递归处理 */
                const ax_arr* val_arr = (const ax_arr*)m->entries[i].v;
                ax_box val_box;
                val_box.tag = (uint32_t)(b->tag - 30);  /* 50→20, 51→21, ..., 54→24 */
                val_box.size = (int64_t)sizeof(ax_arr);
                val_box.payload = (void*)val_arr;
                if (kbuf[0]) { ax_sb_push_cstr(out, "<"); ax_sb_push_cstr(out, kbuf); ax_sb_push_cstr(out, ">"); }
                xml_marshal_box(&val_box, out, NULL);
                if (kbuf[0]) { ax_sb_push_cstr(out, "</"); ax_sb_push_cstr(out, kbuf); ax_sb_push_cstr(out, ">"); }
            } else {
                /* 原始值：按 int64_t 输出（暂只支持 int64 值类型） */
                int64_t v = *(const int64_t*)m->entries[i].v;
                if (kbuf[0]) { ax_sb_push_cstr(out, "<"); ax_sb_push_cstr(out, kbuf); ax_sb_push_cstr(out, ">"); }
                ax_sb_push_int(out, v);
                if (kbuf[0]) { ax_sb_push_cstr(out, "</"); ax_sb_push_cstr(out, kbuf); ax_sb_push_cstr(out, ">"); }
            }
        }
        return;
    }

    /* 数组：ax_arr（size == sizeof(ax_arr)） */
    if (b->size == (int64_t)sizeof(ax_arr)) {
        const ax_arr* a = (const ax_arr*)b->payload;
        if (b->tag == 0) {
            /* boxed object 元素：*elem 为 ax_box* */
            for (int64_t i = 0; i < a->len; i++) {
                ax_box* elem = *(ax_box* const*)((const uint8_t*)a->data + (size_t)i * sizeof(ax_box*));
                xml_marshal_box(elem, out, "item");
            }
        } else {
            /* 原始元素或嵌套复合类型元素：按 tag 对应的元素类型读取 */
            if (b->tag >= 40 && b->tag <= 44) {
                /* 嵌套数组：元素是 ax_arr 结构体（如 int[][]），按 sizeof(ax_arr) 步长读取，
                   构造临时 box（tag = outer_tag - 20，即 20-24）递归处理 */
                int64_t esz = (int64_t)sizeof(ax_arr);
                for (int64_t i = 0; i < a->len; i++) {
                    const ax_arr* elem_arr = (const ax_arr*)((const uint8_t*)a->data + (size_t)i * (size_t)esz);
                    ax_box elem_box;
                    elem_box.tag = (uint32_t)(b->tag - 20);  /* 40→20, 41→21, ..., 44→24 */
                    elem_box.size = (int64_t)sizeof(ax_arr);
                    elem_box.payload = (void*)elem_arr;
                    ax_sb_push_cstr(out, "<item>");
                    xml_marshal_box(&elem_box, out, NULL);
                    ax_sb_push_cstr(out, "</item>");
                }
            } else {
                /* 原始元素：按 tag 对应的元素类型读取，使用正确的元素步长 */
                int64_t esz = 8;
                if (b->tag == 23) esz = 1;       /* bool[] 元素为 C _Bool（1 字节） */
                if (b->tag == 24) esz = (int64_t)sizeof(ax_str);  /* string[] 元素为 ax_str（SSO 后 32 字节，勿硬编码 16） */
                for (int64_t i = 0; i < a->len; i++) {
                    const uint8_t* elem_ptr = (const uint8_t*)a->data + (size_t)i * (size_t)esz;
                    if (b->tag == 20) { /* int[] */
                        int64_t v; memcpy(&v, elem_ptr, 8);
                        ax_sb_push_cstr(out, "<item>");
                        ax_sb_push_int(out, v);
                        ax_sb_push_cstr(out, "</item>");
                    } else if (b->tag == 21) { /* uint64[] */
                        uint64_t v; memcpy(&v, elem_ptr, 8);
                        ax_sb_push_cstr(out, "<item>");
                        ax_sb_push_uint(out, v);
                        ax_sb_push_cstr(out, "</item>");
                    } else if (b->tag == 22) { /* float[] */
                        double v; memcpy(&v, elem_ptr, 8);
                        ax_sb_push_cstr(out, "<item>");
                        ax_sb_push_f64(out, v);
                        ax_sb_push_cstr(out, "</item>");
                    } else if (b->tag == 23) { /* bool[] */
                        int8_t v; memcpy(&v, elem_ptr, 1);
                        ax_sb_push_cstr(out, "<item>");
                        ax_sb_push_cstr(out, v ? "true" : "false");
                        ax_sb_push_cstr(out, "</item>");
                    } else if (b->tag == 24) { /* string[] */
                        ax_str v; memcpy(&v, elem_ptr, sizeof v);
                        ax_sb_push_cstr(out, "<item>");
                        xml_escape(out, v);
                        ax_sb_push_cstr(out, "</item>");
                    } else {
                        /* 未知元素类型：输出空 item */
                        ax_sb_push_cstr(out, "<item></item>");
                    }
                }
            }
        }
        return;
    }

    /* 未知类型 */
    if (tag) { ax_sb_push_cstr(out, "<"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, "></"); ax_sb_push_cstr(out, tag); ax_sb_push_cstr(out, ">"); }
    else { ax_sb_push_cstr(out, "<null/>"); }
}

/* ax_std_encoding_xml_marshal：object/标量 → XML 字符串 */
ax_str ax_std_encoding_xml_marshal(ax_box* v) {
    ax_sb sb;
    ax_sb_init(&sb);
    xml_marshal_box(v, &sb, NULL);
    return ax_sb_finish(&sb);
}

/* ---------- XML 解析器（简单递归下降） ---------- */

typedef struct {
    const char* p;
    int64_t n, i;
    ax_str  emsg;
} xparse;

static void xskip_ws(xparse* x) {
    while (x->i < x->n) {
        char c = x->p[x->i];
        if (c == ' ' || c == '\t' || c == '\n' || c == '\r') x->i++;
        else break;
    }
}

static int xpeek(xparse* x) { return x->i < x->n ? (unsigned char)x->p[x->i] : -1; }

static int xfail(xparse* x, const char* what) {
    if (ax_str_len(x->emsg) == 0) {
        x->emsg = ax_str_from_cstr(what);
    }
    return 0;
}

static int xmatch_lit(xparse* x, const char* lit) {
    int64_t len = (int64_t)strlen(lit);
    if (x->i + len > x->n) return 0;
    if (memcmp(x->p + x->i, lit, (size_t)len) == 0) { x->i += len; return 1; }
    return 0;
}

/* 读取标签名：字母、数字、下划线、连字符、冒号、点 */
static ax_str xread_tag(xparse* x) {
    int64_t start = x->i;
    while (x->i < x->n) {
        char c = x->p[x->i];
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
            (c >= '0' && c <= '9') || c == '_' || c == '-' || c == ':' || c == '.') {
            x->i++;
        } else break;
    }
    return ax_str_from_bytes((const uint8_t*)(x->p + start), x->i - start);
}

/* 跳过直到 '>'，返回 '>' 的位置，失败返回 -1 */
static int64_t xskip_to_gt(xparse* x) {
    while (x->i < x->n && x->p[x->i] != '>') x->i++;
    if (x->i >= x->n) return -1;
    return x->i;
}

/* 读取元素文本内容（直到下一个 '<'） */
static ax_str xread_text(xparse* x) {
    int64_t start = x->i;
    while (x->i < x->n && x->p[x->i] != '<') x->i++;
    return ax_str_from_bytes((const uint8_t*)(x->p + start), x->i - start);
}

/* 解析一个元素：<tag>content</tag> 或 <tag/>，返回 ax_box*（对象或标量）。
   如果 out_tag 不为 NULL，将元素标签名写入其中（供父级用作 map key）。 */
static ax_box* xparse_element(xparse* x, ax_str* out_tag);

/* 解析子元素，构建 ax_map */
static ax_box* xparse_object(xparse* x, const char* tag) {
    ax_map m;
    ax_map_init(&m, 1, (int64_t)sizeof(ax_str), (int64_t)sizeof(ax_box*));

    for (;;) {
        xskip_ws(x);
        if (xpeek(x) == '<') {
            if (xmatch_lit(x, "</")) {
                /* 结束标签 */
            ax_str end_tag = xread_tag(x);
            xskip_ws(x);
            if (!xmatch_lit(x, ">")) { xfail(x, "expected '>'"); ax_str_free(&end_tag); return NULL; }
            /* 验证结束标签与开始标签匹配（忽略大小写不敏感，这里做精确匹配） */
            if (tag && ax_str_len(end_tag) == (int64_t)strlen(tag)
                && memcmp(ax_str_data(end_tag), tag, (size_t)ax_str_len(end_tag)) == 0) {
                ax_str_free(&end_tag);
                break;
            } else {
                xfail(x, "mismatched end tag");
                ax_str_free(&end_tag);
                return NULL;
            }
            } else if (xmatch_lit(x, "<?")) {
                /* XML 声明 <?xml ...?> 跳过 */
                int64_t gt = xskip_to_gt(x);
                if (gt < 0) { xfail(x, "unterminated XML declaration"); return NULL; }
                x->i++; /* 跳过 '>' */
                continue;
            } else if (xmatch_lit(x, "<!")) {
                /* 注释 <!-- ...--> 或 CDATA <![CDATA[...]]> 跳过 */
                int64_t gt = xskip_to_gt(x);
                if (gt < 0) { xfail(x, "unterminated declaration"); return NULL; }
                x->i++; /* 跳过 '>' */
                continue;
            } else {
                /* 子元素：解析子元素，用子标签名作为 key 存入 map */
                ax_str child_tag;
                ax_box* child = xparse_element(x, &child_tag);
                if (child == NULL) { ax_str_free(&child_tag); return NULL; }
                ax_map_put(&m, &child_tag, &child);
                ax_str_free(&child_tag);
            }
        } else {
            /* 纯文本内容 */
            ax_str text = xread_text(x);
            if (ax_str_len(text) > 0) {
                /* 去掉前后空白 */
                int64_t s = 0, e = ax_str_len(text);
                while (s < e && (ax_str_data(text)[s] == ' ' || ax_str_data(text)[s] == '\t' || ax_str_data(text)[s] == '\n' || ax_str_data(text)[s] == '\r')) s++;
                while (e > s && (ax_str_data(text)[e-1] == ' ' || ax_str_data(text)[e-1] == '\t' || ax_str_data(text)[e-1] == '\n' || ax_str_data(text)[e-1] == '\r')) e--;
                if (e > s) {
                    ax_str trimmed = ax_str_from_bytes(ax_str_data(text) + s, e - s);
                    ax_box* box = ax_box_new(AX_TAG_STRING, &trimmed, (int64_t)sizeof(ax_str));
                    ax_str key = ax_str_from_cstr("content");
                    ax_map_put(&m, &key, &box);
                    ax_str_free(&key);  /* ax_map_put 已拷贝 key，释放原件 */
                }
                ax_str_free(&text);  /* 原始文本缓冲区已用完，释放 */
            }
            xskip_ws(x);
            if (xpeek(x) == '<') {
                if (xmatch_lit(x, "</")) {
                    ax_str end_tag = xread_tag(x);
                    xskip_ws(x);
                    if (!xmatch_lit(x, ">")) { xfail(x, "expected '>'"); ax_str_free(&end_tag); return NULL; }
                    if (tag && ax_str_len(end_tag) == (int64_t)strlen(tag)
                        && memcmp(ax_str_data(end_tag), tag, (size_t)ax_str_len(end_tag)) == 0) {
                        ax_str_free(&end_tag);
                        break;
                    } else {
                        xfail(x, "mismatched end tag");
                        ax_str_free(&end_tag);
                        return NULL;
                    }
                } else {
                    /* 还有子元素，继续循环 */
                    continue;
                }
            } else {
                break;
            }
        }
    }

    return ax_box_new(0, &m, (int64_t)sizeof(ax_map));
}

static ax_box* xparse_element(xparse* x, ax_str* out_tag) {
    xskip_ws(x);
    if (!xmatch_lit(x, "<")) { xfail(x, "expected '<'"); return NULL; }

    /* 检查是否是结束标签 </ */
    if (x->i < x->n && x->p[x->i] == '/') { xfail(x, "unexpected end tag"); return NULL; }

    ax_str tag = xread_tag(x);
    if (ax_str_len(tag) == 0) { xfail(x, "empty tag name"); ax_str_free(&tag); return NULL; }
    int tag_owned_by_caller = out_tag != NULL;
    if (out_tag) *out_tag = tag;

    xskip_ws(x);
    /* 跳过属性（简化：忽略所有属性直到 '>' 或 '/>'） */
    int self_closing = 0;
    if (x->i < x->n && x->p[x->i] == '/') {
        self_closing = 1;
        x->i++;
    }
    if (!xmatch_lit(x, ">")) {
        if (!tag_owned_by_caller) ax_str_free(&tag);
        xfail(x, "expected '>'");
        return NULL;
    }

    if (self_closing) {
        /* <tag/> 返回空对象 */
        ax_map m;
        ax_map_init(&m, 1, (int64_t)sizeof(ax_str), (int64_t)sizeof(ax_box*));
        if (!tag_owned_by_caller) ax_str_free(&tag);
        return ax_box_new(0, &m, (int64_t)sizeof(ax_map));
    }

    /* 解析内容。tag 常为 SSO 内嵌串：ax_str_data 返回临时副本栈帧地址且 buf 无
     * NUL 结尾，直接传给 xparse_object（内部用 strlen/memcmp）会读到垃圾并误报
     * "mismatched end tag"。先复制成 NUL 结尾的 C 字符串。 */
    char tagbuf[256];
    int64_t tl = ax_str_len(tag) < (int64_t)sizeof(tagbuf) - 1
        ? ax_str_len(tag) : (int64_t)sizeof(tagbuf) - 1;
    const uint8_t* td = ax_str_is_heap(tag) ? tag.heap
        : (const uint8_t*)((const char*)(&tag) + offsetof(ax_str, buf));
    memcpy(tagbuf, td, (size_t)tl);
    tagbuf[tl] = '\0';
    ax_box* obj = xparse_object(x, tagbuf);
    if (!tag_owned_by_caller) ax_str_free(&tag);
    return obj;
}

static ax_box* xparse_value(xparse* x) {
    xskip_ws(x);
    if (xpeek(x) == '<') return xparse_element(x, NULL);
    /* 顶层纯文本 */
    ax_str text = xread_text(x);
    ax_box* box = ax_box_new(AX_TAG_STRING, &text, (int64_t)sizeof(ax_str));
    return box;
}

/* ax_std_encoding_xml_unmarshal：XML 字符串 → object，返回 0 成功，非 0 失败 */
int ax_std_encoding_xml_unmarshal(ax_str s, ax_box** v) {
    xparse x;
    x.p = (const char*)ax_str_data(s);
    x.n = ax_str_len(s);
    x.i = 0;
    x.emsg = ax_str_empty();

    ax_box* val = xparse_value(&x);
    if (ax_str_len(x.emsg) != 0 || val == NULL) {
        if (v) *v = NULL;
        return -1;
    }

    xskip_ws(&x);
    if (x.i != x.n) {
        /* 允许尾随空白 */
        if (ax_str_len(x.emsg) == 0) {
            x.emsg = ax_str_from_cstr("trailing content after root element");
        }
        if (v) *v = NULL;
        return -1;
    }

    if (v) *v = val;
    return 0;
}

/* ================================================================
 * math.big 子模块（对标 Go math/big，十进制字符串大整数运算，标准 C11）
 * add/mul/div 接收并返回十进制字符串，支持任意精度、正负号。
 * ================================================================ */

typedef struct {
    int8_t* d;   /* 小端数位（d[0] 为个位），NULL 表示数值为 0 */
    int64_t n;   /* 数位个数 */
    int sign;    /* 1 或 -1（n==0 时忽略） */
} BigInt;

static void ax_big_free(BigInt* b) {
    if (b && b->d) { ax_free(b->d); b->d = NULL; b->n = 0; }
}

/* 解析十进制字符串为 BigInt。返回 0 成功，非零失败。空/仅空白视为 0。 */
static int ax_big_from_str(ax_str s, BigInt* out) {
    out->d = NULL; out->n = 0; out->sign = 1;
    const uint8_t* p = ax_str_data(s);
    int64_t len = ax_str_len(s);
    int64_t i = 0;
    while (i < len && (p[i] == ' ' || p[i] == '\t' || p[i] == '\n' || p[i] == '\r')) i++;
    if (i >= len) return 0;
    int sign = 1;
    if (p[i] == '-') { sign = -1; i++; }
    else if (p[i] == '+') { i++; }
    while (i < len && p[i] == '0') i++; /* 去掉前导零 */
    int64_t start = i;
    while (i < len && p[i] >= '0' && p[i] <= '9') i++;
    int64_t ndig = i - start;
    if (ndig == 0) return 0; /* 零或无有效数字 */
    for (int64_t k = start; k < i; k++) {
        if (p[k] < '0' || p[k] > '9') return -1; /* 非法字符 */
    }
    int8_t* digs = (int8_t*)ax_alloc(ndig);
    if (!digs) return -2;
    for (int64_t k = 0; k < ndig; k++) {
        digs[k] = (int8_t)(p[start + ndig - 1 - k] - '0');
    }
    out->d = digs; out->n = ndig; out->sign = sign;
    return 0;
}

/* 比较两个数的大小（仅数值）：-1 表示 |a|<|b|，0 相等，1 表示 |a|>|b| */
static int ax_big_cmp_mag(const BigInt* a, const BigInt* b) {
    if (a->n != b->n) return a->n < b->n ? -1 : 1;
    for (int64_t k = a->n - 1; k >= 0; k--) {
        if (a->d[k] != b->d[k]) return a->d[k] < b->d[k] ? -1 : 1;
    }
    return 0;
}

/* out = |a| + |b|（不考虑符号） */
static int ax_big_add_mag(const BigInt* a, const BigInt* b, BigInt* out) {
    out->d = NULL; out->n = 0; out->sign = 1;
    int64_t na = a->n, nb = b->n;
    int64_t n = na > nb ? na : nb;
    int8_t* d = (int8_t*)ax_alloc(n + 1);
    if (!d) return -1;
    int64_t carry = 0;
    for (int64_t k = 0; k < n; k++) {
        int64_t s = carry;
        if (k < na) s += a->d[k];
        if (k < nb) s += b->d[k];
        d[k] = (int8_t)(s % 10);
        carry = s / 10;
    }
    if (carry) { d[n] = (int8_t)carry; n++; }
    while (n > 1 && d[n - 1] == 0) n--;
    out->d = d; out->n = n;
    if (n == 1 && d[0] == 0) { ax_free(d); out->d = NULL; out->n = 0; }
    return 0;
}

/* out = |a| - |b|（要求 |a| >= |b|，不考虑符号） */
static int ax_big_sub_mag(const BigInt* a, const BigInt* b, BigInt* out) {
    out->d = NULL; out->n = 0; out->sign = 1;
    int64_t na = a->n;
    int8_t* d = (int8_t*)ax_alloc(na);
    if (!d) return -1;
    int64_t borrow = 0;
    for (int64_t k = 0; k < na; k++) {
        int64_t s = (int64_t)a->d[k] - borrow;
        if (k < b->n) s -= b->d[k];
        if (s < 0) { s += 10; borrow = 1; } else borrow = 0;
        d[k] = (int8_t)s;
    }
    int64_t n = na;
    while (n > 1 && d[n - 1] == 0) n--;
    out->d = d; out->n = n;
    if (n == 1 && d[0] == 0) { ax_free(d); out->d = NULL; out->n = 0; }
    return 0;
}

/* out = in * small（small 为 0..9，不考虑符号） */
static int ax_big_mul_small(const BigInt* in, int8_t small, BigInt* out) {
    out->d = NULL; out->n = 0; out->sign = 1;
    if (in->n == 0 || small == 0) return 0;
    int8_t* d = (int8_t*)ax_alloc(in->n + 1);
    if (!d) return -1;
    int64_t carry = 0;
    for (int64_t k = 0; k < in->n; k++) {
        int64_t s = (int64_t)in->d[k] * (int64_t)small + carry;
        d[k] = (int8_t)(s % 10);
        carry = s / 10;
    }
    int64_t n = in->n;
    if (carry) { d[n] = (int8_t)carry; n++; }
    while (n > 1 && d[n - 1] == 0) n--;
    out->d = d; out->n = n;
    if (n == 1 && d[0] == 0) { ax_free(d); out->d = NULL; out->n = 0; }
    return 0;
}

/* out = in + small（small 为 0..9，不考虑符号） */
static int ax_big_add_small(const BigInt* in, int8_t small, BigInt* out) {
    out->d = NULL; out->n = 0; out->sign = 1;
    if (small == 0) {
        if (in->n == 0) return 0;
        int8_t* d = (int8_t*)ax_alloc(in->n);
        if (!d) return -1;
        memcpy(d, in->d, (size_t)in->n);
        out->d = d; out->n = in->n;
        return 0;
    }
    int64_t n = in->n;
    int8_t* d = (int8_t*)ax_alloc(n + 1);
    if (!d) return -1;
    memcpy(d, in->d, (size_t)n);
    int64_t carry = small;
    for (int64_t k = 0; k < n && carry; k++) {
        int64_t s = (int64_t)d[k] + carry;
        d[k] = (int8_t)(s % 10);
        carry = s / 10;
    }
    if (carry) { d[n] = (int8_t)carry; n++; }
    while (n > 1 && d[n - 1] == 0) n--;
    out->d = d; out->n = n;
    if (n == 1 && d[0] == 0) { ax_free(d); out->d = NULL; out->n = 0; }
    return 0;
}

/* out = |a| * |b|（不考虑符号） */
static int ax_big_mul_mag(const BigInt* a, const BigInt* b, BigInt* out) {
    out->d = NULL; out->n = 0; out->sign = 1;
    if (a->n == 0 || b->n == 0) return 0;
    int64_t na = a->n, nb = b->n;
    int8_t* d = (int8_t*)ax_alloc(na + nb);
    if (!d) return -1;
    for (int64_t k = 0; k < na + nb; k++) d[k] = 0;
    for (int64_t i = 0; i < na; i++) {
        int64_t carry = 0;
        for (int64_t j = 0; j < nb; j++) {
            int64_t s = (int64_t)d[i + j] + (int64_t)a->d[i] * (int64_t)b->d[j] + carry;
            d[i + j] = (int8_t)(s % 10);
            carry = s / 10;
        }
        int64_t pos = i + nb;
        while (carry) {
            int64_t s = (int64_t)d[pos] + carry;
            d[pos] = (int8_t)(s % 10);
            carry = s / 10;
            pos++;
        }
    }
    int64_t n = na + nb;
    while (n > 1 && d[n - 1] == 0) n--;
    out->d = d; out->n = n;
    if (n == 1 && d[0] == 0) { ax_free(d); out->d = NULL; out->n = 0; }
    return 0;
}

/* out = |a| / |b| 商（整除、向零截断，要求 b 非零，不考虑符号） */
static int ax_big_div_mag(const BigInt* a, const BigInt* b, BigInt* out) {
    out->d = NULL; out->n = 0; out->sign = 1;
    if (b->n == 0) return -1; /* 除以零 */
    if (ax_big_cmp_mag(a, b) < 0) return 0; /* 商为 0 */
    int64_t na = a->n;
    BigInt rem; rem.d = NULL; rem.n = 0; rem.sign = 1;
    int8_t* qdigs = (int8_t*)ax_alloc(na);
    if (!qdigs) { ax_big_free(&rem); return -1; }
    int64_t qlen = 0;
    int started = 0;
    for (int64_t i = na - 1; i >= 0; i--) {
        BigInt tmp;
        if (ax_big_mul_small(&rem, 10, &tmp) != 0) { ax_big_free(&rem); ax_free(qdigs); return -1; }
        ax_big_free(&rem);
        rem = tmp;
        BigInt tmp2;
        if (ax_big_add_small(&rem, a->d[i], &tmp2) != 0) { ax_big_free(&rem); ax_free(qdigs); return -1; }
        ax_big_free(&rem);
        rem = tmp2;
        int8_t q = 0;
        for (int8_t cand = 9; cand >= 0; cand--) {
            BigInt prod;
            if (ax_big_mul_small(b, cand, &prod) != 0) { ax_big_free(&rem); ax_free(qdigs); return -1; }
            int cmp = ax_big_cmp_mag(&rem, &prod);
            ax_big_free(&prod);
            if (cmp >= 0) { q = cand; break; }
        }
        if (q > 0) {
            BigInt prod;
            if (ax_big_mul_small(b, q, &prod) != 0) { ax_big_free(&rem); ax_free(qdigs); return -1; }
            BigInt newrem;
            if (ax_big_sub_mag(&rem, &prod, &newrem) != 0) { ax_big_free(&rem); ax_big_free(&prod); ax_free(qdigs); return -1; }
            ax_big_free(&rem); ax_big_free(&prod);
            rem = newrem;
        }
        if (started || q > 0) {
            qdigs[qlen++] = q;
            started = 1;
        }
    }
    ax_big_free(&rem);
    if (qlen == 0) { ax_free(qdigs); return 0; }
    int8_t* d = (int8_t*)ax_alloc(qlen);
    if (!d) { ax_free(qdigs); return -1; }
    for (int64_t k = 0; k < qlen; k++) d[k] = qdigs[qlen - 1 - k];
    ax_free(qdigs);
    out->d = d; out->n = qlen; out->sign = 1;
    while (out->n > 1 && out->d[out->n - 1] == 0) out->n--;
    if (out->n == 1 && out->d[0] == 0) { ax_free(out->d); out->d = NULL; out->n = 0; }
    return 0;
}

/* BigInt -> ax_str 十进制字符串（结果由 ax_sb 托管） */
static int ax_big_to_str(const BigInt* b, ax_str* out) {
    (*out).tag = 0;
    ax_sb sb; ax_sb_init(&sb);
    if (b->n == 0) {
        ax_sb_push_cstr(&sb, "0");
    } else {
        if (b->sign < 0) ax_sb_push_cstr(&sb, "-");
        int8_t* buf = (int8_t*)ax_alloc(b->n + 1);
        if (!buf) return -1;
        for (int64_t k = 0; k < b->n; k++) buf[k] = (int8_t)('0' + b->d[b->n - 1 - k]);
        buf[b->n] = '\0';
        ax_sb_push_cstr(&sb, (const char*)buf);
        ax_free(buf);
    }
    *out = ax_sb_finish(&sb);
    return 0;
}

/* 大整数相加：返回字符串；非法输入或除以零返回空字符串。 */
ax_str ax_std_math_big_add(ax_str a, ax_str b) {
    ax_str empty = ax_str_make_lit((const uint8_t*)"", 0);
    BigInt A, B, R;
    if (ax_big_from_str(a, &A) != 0 || ax_big_from_str(b, &B) != 0) { ax_big_free(&A); ax_big_free(&B); return empty; }
    if (A.n == 0) { ax_big_free(&A); ax_str r; if (ax_big_to_str(&B, &r) != 0) { ax_big_free(&B); return empty; } ax_big_free(&B); return r; }
    if (B.n == 0) { ax_big_free(&B); ax_str r; if (ax_big_to_str(&A, &r) != 0) { ax_big_free(&A); return empty; } ax_big_free(&A); return r; }
    int sign;
    if (A.sign == B.sign) {
        sign = A.sign;
        ax_big_add_mag(&A, &B, &R);
    } else {
        int cmp = ax_big_cmp_mag(&A, &B);
        if (cmp == 0) { ax_big_free(&A); ax_big_free(&B); empty = ax_str_make_lit((const uint8_t*)"0", 1); return empty; }
        if (cmp > 0) { sign = A.sign; ax_big_sub_mag(&A, &B, &R); }
        else { sign = B.sign; ax_big_sub_mag(&B, &A, &R); }
    }
    ax_big_free(&A); ax_big_free(&B);
    R.sign = sign;
    ax_str r;
    if (ax_big_to_str(&R, &r) != 0) { ax_big_free(&R); return empty; }
    ax_big_free(&R);
    return r;
}

/* 大整数相乘：返回字符串；非法输入或除以零返回空字符串。 */
ax_str ax_std_math_big_mul(ax_str a, ax_str b) {
    ax_str empty = ax_str_make_lit((const uint8_t*)"", 0);
    BigInt A, B, R;
    if (ax_big_from_str(a, &A) != 0 || ax_big_from_str(b, &B) != 0) { ax_big_free(&A); ax_big_free(&B); return empty; }
    if (A.n == 0 || B.n == 0) { ax_big_free(&A); ax_big_free(&B); empty = ax_str_make_lit((const uint8_t*)"0", 1); return empty; }
    ax_big_mul_mag(&A, &B, &R);
    R.sign = A.sign * B.sign;
    ax_big_free(&A); ax_big_free(&B);
    ax_str r;
    if (ax_big_to_str(&R, &r) != 0) { ax_big_free(&R); return empty; }
    ax_big_free(&R);
    return r;
}

/* 大整数相除（整除，向零截断）：返回字符串；除以零或非法输入返回空字符串。 */
ax_str ax_std_math_big_div(ax_str a, ax_str b) {
    ax_str empty = ax_str_make_lit((const uint8_t*)"", 0);
    BigInt A, B, R;
    if (ax_big_from_str(a, &A) != 0 || ax_big_from_str(b, &B) != 0) { ax_big_free(&A); ax_big_free(&B); return empty; }
    if (B.n == 0) { ax_big_free(&A); ax_big_free(&B); return empty; } /* 除以零 */
    if (A.n == 0) { ax_big_free(&A); ax_big_free(&B); empty = ax_str_make_lit((const uint8_t*)"0", 1); return empty; }
    ax_big_div_mag(&A, &B, &R);
    if (R.n == 0) { ax_big_free(&A); ax_big_free(&B); empty = ax_str_make_lit((const uint8_t*)"0", 1); return empty; }
    R.sign = A.sign * B.sign;
    ax_big_free(&A); ax_big_free(&B);
    ax_str r;
    if (ax_big_to_str(&R, &r) != 0) { ax_big_free(&R); return empty; }
    ax_big_free(&R);
    return r;
}

/* ================================================================
 * os.user 子模块（对标 Go os/user，C11 真实实现）
 * current：Windows 用 GetUserNameA，Unix 用 getpwuid(getuid())->pw_name
 * lookup：Unix 用 getpwnam，Windows 暂不支持（返回空串）
 * 结果由 ax_sb 构建，调用方无需手动释放。
 * ================================================================ */

/* 查询当前用户信息：返回用户名字符串，失败返回空串。 */
ax_str ax_os_user_current(void) {
    ax_sb sb; ax_sb_init(&sb);
#if defined(_WIN32)
    DWORD n = 0;
    if (!GetUserNameA(NULL, &n) && GetLastError() != ERROR_INSUFFICIENT_BUFFER) {
        return ax_str_empty();
    }
    char* buf = (char*)ax_alloc((int64_t)n);
    if (!buf) return ax_str_empty();
    if (GetUserNameA(buf, &n)) {
        ax_sb_push_cstr(&sb, buf);
    }
    ax_free(buf);
#elif defined(AX_FREESTANDING)
    /* 裸机：无用户概念，返回空串 */
    (void)sb;
#else
    uid_t uid = getuid();
    struct passwd* pw = getpwuid(uid);
    if (pw && pw->pw_name) {
        ax_sb_push_cstr(&sb, pw->pw_name);
    }
#endif
    return ax_sb_finish(&sb);
}

/* 根据用户名查询用户信息：返回用户名字符串，失败返回空串。 */
ax_str ax_os_user_lookup(ax_str username) {
    ax_sb sb; ax_sb_init(&sb);
#if defined(AX_FREESTANDING)
    (void)username; /* 裸机：无用户概念，返回空串 */
#elif !defined(_WIN32)
    char* name = (char*)ax_alloc(ax_str_len(username) + 1);
    if (!name) return ax_sb_finish(&sb);
    memcpy(name, ax_str_data(username), ax_str_len(username));
    name[ax_str_len(username)] = '\0';
    struct passwd* pw = getpwnam(name);
    ax_free(name);
    if (pw && pw->pw_name) {
        ax_sb_push_cstr(&sb, pw->pw_name);
    }
#else
    /* Windows：按用户名查询本地用户。Windows 上无 Unix 风格的 passwd 数据库，
       直接返回查询的用户名本身（对标 Go os/user.Lookup 在 Windows 上的行为）。 */
    ax_sb_push_cstr(&sb, (const char*)ax_str_data(username));
#endif
    return ax_sb_finish(&sb);
}

/* ================================================================
 * iter 子模块 stub（对标 Go iter，纯 stub，不做真实迭代）
 * ================================================================ */

/* 序列迭代器 stub：返回 0 */
int ax_std_iter_seq(int f) {
    (void)f;
    return 0;
}

/* 范围迭代 stub：返回空数组 */
ax_arr ax_std_iter_rangeSeq(int start, int end) {
    (void)start; (void)end;
    ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
}

/* 迭代器映射 stub：返回空数组 */
ax_arr ax_std_iter_mapIter(ax_arr it, int f) {
    (void)it; (void)f;
    ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
}

/* 迭代器过滤 stub：返回空数组 */
ax_arr ax_std_iter_filter(ax_arr it, int f) {
    (void)it; (void)f;
    ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
}

/* ================================================================
 * crypto/sha512（对标 Go crypto/sha512，FIPS 180-4，标准 C11 实现）
 * ================================================================ */

#define SHA512_DIGEST_LEN 64
#define SHA512_BLOCK_LEN 128

static const uint64_t sha512_k[80] = {
    0x428a2f98d728ae22ULL, 0x7137449123ef65cdULL, 0xb5c0fbcfec4d3b2fULL, 0xe9b5dba58189dbbcULL,
    0x3956c25bf348b538ULL, 0x59f111f1b605d019ULL, 0x923f82a4af194f9bULL, 0xab1c5ed5da6d8118ULL,
    0xd807aa98a3030242ULL, 0x12835b0145706fbeULL, 0x243185be4ee4b28cULL, 0x550c7dc3d5ffb4e2ULL,
    0x72be5d74f27b896fULL, 0x80deb1fe3b1696b1ULL, 0x9bdc06a725c71235ULL, 0xc19bf174cf692694ULL,
    0xe49b69c19ef14ad2ULL, 0xefbe4786384f25e3ULL, 0x0fc19dc68b8cd5b5ULL, 0x240ca1cc77ac9c65ULL,
    0x2de92c6f592b0275ULL, 0x4a7484aa6ea6e483ULL, 0x5cb0a9dcbd41fbd4ULL, 0x76f988da831153b5ULL,
    0x983e5152ee66dfabULL, 0xa831c66d2db43210ULL, 0xb00327c898fb213fULL, 0xbf597fc7beef0ee4ULL,
    0xc6e00bf33da88fc2ULL, 0xd5a79147930aa725ULL, 0x06ca6351e003826fULL, 0x142929670a0e6e70ULL,
    0x27b70a8546d22ffcULL, 0x2e1b21385c26c926ULL, 0x4d2c6dfc5ac42aedULL, 0x53380d139d95b3dfULL,
    0x650a73548baf63deULL, 0x766a0abb3c77b2a8ULL, 0x81c2c92e47edaee6ULL, 0x92722c851482353bULL,
    0xa2bfe8a14cf10364ULL, 0xa81a664bbc423001ULL, 0xc24b8b70d0f89791ULL, 0xc76c51a30654be30ULL,
    0xd192e819d6ef5218ULL, 0xd69906245565a910ULL, 0xf40e35855771202aULL, 0x106aa07032bbd1b8ULL,
    0x19a4c116b8d2d0c8ULL, 0x1e376c085141ab53ULL, 0x2748774cdf8eeb99ULL, 0x34b0bcb5e19b48a8ULL,
    0x391c0cb3c5c95a63ULL, 0x4ed8aa4ae3418acbULL, 0x5b9cca4f7763e373ULL, 0x682e6ff3d6b2b8a3ULL,
    0x748f82ee5defb2fcULL, 0x78a5636f43172f60ULL, 0x84c87814a1f0ab72ULL, 0x8cc702081a6439ecULL,
    0x90befffa23631e28ULL, 0xa4506cebde82bde9ULL, 0xbef9a3f7b2c67915ULL, 0xc67178f2e372532bULL,
    0xca273eceea26619cULL, 0xd186b8c721c0c207ULL, 0xeada7dd6cde0eb1eULL, 0xf57d4f7fee6ed178ULL,
    0x06f067aa72176fbaULL, 0x0a637dc5a2c898a6ULL, 0x113f9804bef90daeULL, 0x1b710b35131c471bULL,
    0x28db77f523047d84ULL, 0x32caab7b40c72493ULL, 0x3c9ebe0a15c9bebcULL, 0x431d67c49c100d4cULL,
    0x4cc5d4becb3e42b6ULL, 0x597f299cfc657e2aULL, 0x5fcb6fab3ad6faecULL, 0x6c44198c4a475817ULL
};

typedef struct {
    uint64_t state[8];
    uint64_t count;
    uint8_t buffer[128];
} sha512_ctx;

static uint64_t sha512_rotr(uint64_t x, int n) {
    return (x >> n) | (x << (64 - n));
}

static void sha512_transform(uint64_t state[8], const uint8_t block[128]) {
    uint64_t w[80];
    for (int i = 0; i < 16; i++) {
        w[i] = ((uint64_t)block[i * 8] << 56) |
               ((uint64_t)block[i * 8 + 1] << 48) |
               ((uint64_t)block[i * 8 + 2] << 40) |
               ((uint64_t)block[i * 8 + 3] << 32) |
               ((uint64_t)block[i * 8 + 4] << 24) |
               ((uint64_t)block[i * 8 + 5] << 16) |
               ((uint64_t)block[i * 8 + 6] << 8)  |
               ((uint64_t)block[i * 8 + 7]);
    }
    for (int i = 16; i < 80; i++) {
        uint64_t s0 = sha512_rotr(w[i - 15], 1) ^ sha512_rotr(w[i - 15], 8) ^ (w[i - 15] >> 7);
        uint64_t s1 = sha512_rotr(w[i - 2], 19) ^ sha512_rotr(w[i - 2], 61) ^ (w[i - 2] >> 6);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint64_t a = state[0], b = state[1], c = state[2], d = state[3];
    uint64_t e = state[4], f = state[5], g = state[6], h = state[7];
    for (int i = 0; i < 80; i++) {
        uint64_t s1 = sha512_rotr(e, 14) ^ sha512_rotr(e, 18) ^ sha512_rotr(e, 41);
        uint64_t ch = (e & f) ^ ((~e) & g);
        uint64_t temp1 = h + s1 + ch + sha512_k[i] + w[i];
        uint64_t s0 = sha512_rotr(a, 28) ^ sha512_rotr(a, 34) ^ sha512_rotr(a, 39);
        uint64_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint64_t temp2 = s0 + maj;
        h = g; g = f; f = e; e = d + temp1;
        d = c; c = b; b = a; a = temp1 + temp2;
    }
    state[0] += a; state[1] += b; state[2] += c; state[3] += d;
    state[4] += e; state[5] += f; state[6] += g; state[7] += h;
}

static void sha512_init(sha512_ctx* ctx) {
    ctx->state[0] = 0x6a09e667f3bcc908ULL;
    ctx->state[1] = 0xbb67ae8584caa73bULL;
    ctx->state[2] = 0x3c6ef372fe94f82bULL;
    ctx->state[3] = 0xa54ff53a5f1d36f1ULL;
    ctx->state[4] = 0x510e527fade682d1ULL;
    ctx->state[5] = 0x9b05688c2b3e6c1fULL;
    ctx->state[6] = 0x1f83d9abfb41bd6bULL;
    ctx->state[7] = 0x5be0cd19137e2179ULL;
    ctx->count = 0;
    memset(ctx->buffer, 0, 128);
}

static void sha512_update(sha512_ctx* ctx, const uint8_t* data, int64_t len) {
    int64_t i = 0;
    while (len > 0) {
        int64_t gap = 128 - (int64_t)(ctx->count & 127);
        if (len < gap) gap = len;
        memcpy(ctx->buffer + (ctx->count & 127), data + i, (size_t)gap);
        ctx->count += (uint64_t)gap;
        len -= gap;
        i += gap;
        if ((ctx->count & 127) == 0) {
            sha512_transform(ctx->state, ctx->buffer);
        }
    }
}

static void sha512_final(sha512_ctx* ctx, uint8_t digest[64]) {
    uint64_t count = ctx->count;
    uint8_t pad[128];
    pad[0] = 0x80;
    memset(pad + 1, 0, 127);
    int64_t padlen = (count % 128 < 112) ? (111 - (int64_t)(count % 128)) : (239 - (int64_t)(count % 128));
    sha512_update(ctx, pad, (int64_t)(padlen + 1));
    /* SHA-512 要求 128 位位长度大端存储（FIPS 180-4）。
     * 高 64 位始终为 0（消息长度 < 2^64 位），低 64 位大端存储。
     * 注意：不能对 uint64_t 移位 >= 64 位（C11 未定义行为）。 */
    uint64_t bitlen = count * 8;
    uint8_t bits[16] = {0};
    for (int i = 0; i < 8; i++) {
        bits[15 - i] = (uint8_t)((bitlen >> (i * 8)) & 0xFF);
    }
    sha512_update(ctx, bits, 16);
    for (int i = 0; i < 8; i++) {
        digest[i * 8]     = (uint8_t)(ctx->state[i] >> 56);
        digest[i * 8 + 1] = (uint8_t)((ctx->state[i] >> 48) & 0xFF);
        digest[i * 8 + 2] = (uint8_t)((ctx->state[i] >> 40) & 0xFF);
        digest[i * 8 + 3] = (uint8_t)((ctx->state[i] >> 32) & 0xFF);
        digest[i * 8 + 4] = (uint8_t)((ctx->state[i] >> 24) & 0xFF);
        digest[i * 8 + 5] = (uint8_t)((ctx->state[i] >> 16) & 0xFF);
        digest[i * 8 + 6] = (uint8_t)((ctx->state[i] >> 8) & 0xFF);
        digest[i * 8 + 7] = (uint8_t)(ctx->state[i] & 0xFF);
    }
}

ax_arr ax_sha512_sum(ax_arr data) {
    sha512_ctx ctx;
    sha512_init(&ctx);
    int64_t* int_data = (int64_t*)data.data;
    uint8_t* byte_buf = (uint8_t*)ax_alloc(data.len);
    for (int64_t i = 0; i < data.len; i++) {
        byte_buf[i] = (uint8_t)(int_data[i] & 0xFF);
    }
    sha512_update(&ctx, (const uint8_t*)byte_buf, data.len);
    ax_free(byte_buf);
    uint8_t digest[SHA512_DIGEST_LEN];
    sha512_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA512_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA512_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA512_DIGEST_LEN;
    a.cap = SHA512_DIGEST_LEN;
    return a;
}

/* SHA-512 字符串摘要：对标 Go crypto/sha512，输入字符串直接计算摘要 */
ax_arr ax_sha512_sum_string(ax_str s) {
    sha512_ctx ctx;
    sha512_init(&ctx);
    sha512_update(&ctx, ax_str_data(s), ax_str_len(s));
    uint8_t digest[SHA512_DIGEST_LEN];
    sha512_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA512_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA512_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA512_DIGEST_LEN;
    a.cap = SHA512_DIGEST_LEN;
    return a;
}

/* SHA-512 文件摘要：读取文件全部内容后计算摘要 */
ax_arr ax_sha512_sum_file(ax_str path) {
    ax_str content;
    if (ax_read_file(path, &content) != 0) {
        ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
    }
    sha512_ctx ctx;
    sha512_init(&ctx);
    sha512_update(&ctx, ax_str_data(content), ax_str_len(content));
    uint8_t digest[SHA512_DIGEST_LEN];
    sha512_final(&ctx, digest);
    ax_arr a;
    a.data = ax_alloc(SHA512_DIGEST_LEN * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int i = 0; i < SHA512_DIGEST_LEN; i++) {
        out[i] = (int64_t)digest[i];
    }
    a.len = SHA512_DIGEST_LEN;
    a.cap = SHA512_DIGEST_LEN;
    ax_str_free(&content); /* ax_read_file 分配的 content，用完释放，避免泄漏 */
    return a;
}

/* ================================================================
 * crypto/rand（对标 Go crypto/rand，标准 C11 实现）
 * 使用平台安全随机源：Windows 走 CryptGenRandom，Unix 走 /dev/urandom
 * ================================================================ */

static int64_t rand_platform_read(uint8_t* buf, int64_t len) {
#ifdef _WIN32
    HCRYPTPROV hProv = 0;
    if (!CryptAcquireContext(&hProv, NULL, NULL, PROV_RSA_FULL, CRYPT_VERIFYCONTEXT | CRYPT_MACHINE_KEYSET)) {
        if (!CryptAcquireContext(&hProv, NULL, NULL, PROV_RSA_FULL, CRYPT_VERIFYCONTEXT)) {
            return -1;
        }
    }
    int ok = CryptGenRandom(hProv, (DWORD)len, buf) ? 0 : -1;
    CryptReleaseContext(hProv, 0);
    return ok == 0 ? len : -1;
#elif defined(AX_FREESTANDING)
    /* 裸机：无平台安全随机源；硬件 RNG 可由目标板层另行接入 */
    (void)buf;
    (void)len;
    return -1;
#else
    FILE* f = fopen("/dev/urandom", "rb");
    if (!f) return -1;
    size_t n = fread(buf, 1, (size_t)len, f);
    fclose(f);
    return (int64_t)n;
#endif
}

ax_arr ax_std_rand_bytes(int64_t n) {
    if (n <= 0) {
        ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
    }
    uint8_t* buf = (uint8_t*)ax_alloc(n);
    int64_t got = rand_platform_read(buf, n);
    if (got < 0) {
        ax_free(buf);
        ax_arr a; a.data = NULL; a.len = 0; a.cap = 0; return a;
    }
    ax_arr a;
    a.data = ax_alloc(got * (int64_t)sizeof(int64_t));
    int64_t* out = (int64_t*)a.data;
    for (int64_t i = 0; i < got; i++) {
        out[i] = (int64_t)buf[i];
    }
    ax_free(buf);
    a.len = got;
    a.cap = got;
    return a;
}

int64_t ax_std_rand_int(int64_t n) {
    if (n <= 0) return 0;
    uint8_t buf[8];
    if (rand_platform_read(buf, 8) < 0) {
        /* 回退：用 ax_rand_int（非加密安全，但可用） */
        return ax_rand_int(n);
    }
    uint64_t v = 0;
    for (int i = 0; i < 8; i++) v = (v << 8) | buf[i];
    /* 避免模偏差：拒绝采样 */
    uint64_t limit = (~(uint64_t)0) - ((~(uint64_t)0) % (uint64_t)n);
    while (v >= limit) {
        if (rand_platform_read(buf, 8) < 0) return ax_rand_int(n);
        v = 0;
        for (int i = 0; i < 8; i++) v = (v << 8) | buf[i];
    }
    return (int64_t)(v % (uint64_t)n);
}

int ax_std_rand_read(ax_arr buf) {
    if (buf.len <= 0) return 0;
    int64_t* int_data = (int64_t*)buf.data;
    uint8_t* byte_buf = (uint8_t*)ax_alloc(buf.len);
    for (int64_t i = 0; i < buf.len; i++) {
        byte_buf[i] = (uint8_t)(int_data[i] & 0xFF);
    }
    int64_t got = rand_platform_read(byte_buf, buf.len);
    if (got < 0) {
        ax_free(byte_buf);
        return -1;
    }
    for (int64_t i = 0; i < got; i++) {
        int_data[i] = (int64_t)byte_buf[i];
    }
    ax_free(byte_buf);
    return (int)got;
}

/* ================================================================
 * path 模块（对标 Go path，斜杠分隔路径，不依赖 OS 分隔符）
 * 纯标准 C11 字符串操作，无需外部库。
 * ================================================================ */

/* 辅助：查找字符串中最后一个 '/' 的索引，未找到返回 -1 */
static int64_t path_last_slash(ax_str s) {
    for (int64_t i = ax_str_len(s) - 1; i >= 0; i--) {
        if (ax_str_data(s)[i] == '/') return i;
    }
    return -1;
}

/* 辅助：查找字符串中最后一个 '.' 的索引（在最后一个 '/' 之后），未找到返回 -1 */
static int64_t path_last_dot_after_slash(ax_str s) {
    int64_t slash = path_last_slash(s);
    for (int64_t i = ax_str_len(s) - 1; i > slash; i--) {
        if (ax_str_data(s)[i] == '.') return i;
    }
    return -1;
}

/* path.Join：将多个路径片段用 '/' 连接，清理冗余斜杠 */
ax_str ax_std_path_join(ax_arr parts) {
    int64_t n = parts.len;
    ax_str* strs = (ax_str*)parts.data;
    /* 计算总长度：各片段长度之和 + (n-1) 个分隔符 + 结束符 */
    int64_t total = 0;
    for (int64_t i = 0; i < n; i++) total += ax_str_len(strs[i]);
    if (n > 1) total += (n - 1);
    char* buf = (char*)ax_alloc(total + 1);
    int64_t pos = 0;
    int need_sep = 0;
    for (int64_t i = 0; i < n; i++) {
        ax_str s = strs[i];
        /* 跳过空片段 */
        if (ax_str_len(s) == 0) continue;
        /* 如果前一个片段非空且当前片段不以 '/' 开头，且前一个不以 '/' 结尾，插入分隔符 */
        if (need_sep && ax_str_data(s)[0] != '/' && pos > 0 && buf[pos - 1] != '/') {
            buf[pos++] = '/';
        }
        memcpy(buf + pos, ax_str_data(s), (size_t)ax_str_len(s));
        pos += ax_str_len(s);
        need_sep = 1;
    }
    buf[pos] = '\0';
    ax_str r = ax_str_from_bytes(buf, pos);
    return r;
}

/* path.Dir：返回路径的目录部分 */
ax_str ax_std_path_dir(ax_str path) {
    int64_t slash = path_last_slash(path);
    if (slash < 0) {
        ax_str r = ax_str_from_bytes((char*)".", 1);
        return r;
    }
    /* 处理尾部斜杠：dir("/a/b/") => "/a/b" */
    int64_t end = slash;
    while (end > 0 && ax_str_data(path)[end - 1] == '/') end--;
    if (end == 0) {
        ax_str r = ax_str_from_bytes((char*)"/", 1);
        return r;
    }
    ax_str r = ax_str_from_bytes(ax_str_data(path), end);
    return r;
}

/* path.Base：返回路径的文件名部分（最后一个 '/' 之后） */
ax_str ax_std_path_base(ax_str path) {
    int64_t slash = path_last_slash(path);
    if (slash < 0) {
        return path;
    }
    ax_str r = ax_str_from_bytes(ax_str_data(path) + slash + 1, ax_str_len(path) - slash - 1);
    return r;
}

/* path.Ext：返回扩展名（最后一个 '.' 之后，含点）；无扩展名返回空串 */
ax_str ax_std_path_ext(ax_str path) {
    int64_t dot = path_last_dot_after_slash(path);
    if (dot < 0 || dot == 0) {
        ax_str r = ax_str_from_bytes((char*)"", 0);
        return r;
    }
    /* 如果点是文件名的第一个字符（如 .bashrc），不视为扩展名 */
    int64_t slash = path_last_slash(path);
    if (dot == slash + 1) {
        ax_str r = ax_str_from_bytes((char*)"", 0);
        return r;
    }
    ax_str r = ax_str_from_bytes(ax_str_data(path) + dot, ax_str_len(path) - dot);
    return r;
}

/* path.Clean：规范化路径，删除冗余斜杠并解析 . 和 .. */
ax_str ax_std_path_clean(ax_str path) {
    int64_t n = ax_str_len(path);
    char* buf = (char*)ax_alloc(n + 1);
    int64_t pos = 0;
    int64_t i = 0;
    /* 跳过开头的斜杠 */
    while (i < n && ax_str_data(path)[i] == '/') i++;
    int is_abs = (i > 0 && ax_str_data(path)[0] == '/');
    if (is_abs) buf[pos++] = '/';
    /* 逐段处理 */
    while (i < n) {
        /* 跳过斜杠 */
        while (i < n && ax_str_data(path)[i] == '/') i++;
        if (i >= n) break;
        /* 提取一段 */
        int64_t seg_start = i;
        while (i < n && ax_str_data(path)[i] != '/') i++;
        int64_t seg_len = i - seg_start;
        if (seg_len == 1 && ax_str_data(path)[seg_start] == '.') {
            /* 忽略 "." */
            continue;
        }
        if (seg_len == 2 && ax_str_data(path)[seg_start] == '.' && ax_str_data(path)[seg_start + 1] == '.') {
            /* ".."：回退一级 */
            if (pos > 0 && buf[pos - 1] != '/') {
                /* 找到上一个 '/'，删除上一级目录 */
                int64_t j = pos - 1;
                while (j > 0 && buf[j - 1] != '/') j--;
                pos = j;
            } else if (!is_abs) {
                /* 相对路径且栈顶为空或以 '/' 结尾：保留 ".." */
                if (pos > 0 && buf[pos - 1] != '/') buf[pos++] = '/';
                memcpy(buf + pos, ax_str_data(path) + seg_start, (size_t)seg_len);
                pos += seg_len;
            }
            /* 绝对路径中在根以上的 ".." 被忽略 */
            continue;
        }
        /* 正常片段：若需要则插入分隔符 */
        if (pos > 0 && buf[pos - 1] != '/') buf[pos++] = '/';
        memcpy(buf + pos, ax_str_data(path) + seg_start, (size_t)seg_len);
        pos += seg_len;
    }
    if (pos == 0) {
        buf[pos++] = '.';
    }
    buf[pos] = '\0';
    ax_str r = ax_str_from_bytes(buf, pos);
    return r;
}

/* path.IsAbs：判断是否为绝对路径（以 '/' 开头） */
int ax_std_path_is_abs(ax_str path) {
    if (ax_str_len(path) > 0 && ax_str_data(path)[0] == '/') return 1;
    return 0;
}

/* ================================================================
 * locale 模块（对标 C <locale.h>，setlocale / localeconv）
 * 纯标准 C11，无需外部库。
 * ================================================================ */

/* setlocale：设置或查询本地化类别。
 * 成功返回当前本地化名称字符串，失败返回空字符串。 */
ax_str ax_std_locale_setlocale(int category, ax_str locale) {
#if defined(AX_FREESTANDING)
    /* 裸机：无本地化设施，返回空串 */
    (void)category;
    (void)locale;
    return ax_str_empty();
#else
    const char* loc = (ax_str_len(locale) > 0 && ax_str_data(locale) != NULL)
        ? (const char*)ax_str_data(locale)
        : NULL;
    char* result = setlocale(category, loc);
    if (result == NULL) {
        ax_str s = ax_str_make_lit((const uint8_t*)"", 0);
        return s;
    }
    ax_str s = ax_str_from_bytes((const uint8_t*)result, (int64_t)strlen(result));
    return s;
#endif
}

/* localeconv：获取本地化数字/货币格式信息。
 * 将 struct lconv 的字段格式化为分号分隔的字符串返回。 */
ax_str ax_std_locale_localeconv(void) {
#if defined(AX_FREESTANDING)
    /* 裸机：无本地化设施，返回空串 */
    return ax_str_empty();
#else
    struct lconv* lc = localeconv();
    if (lc == NULL) {
        ax_str s = ax_str_make_lit((const uint8_t*)"", 0);
        return s;
    }
    char* buf = (char*)ax_alloc(512);
    if (buf == NULL) {
        ax_str s = ax_str_make_lit((const uint8_t*)"", 0);
        return s;
    }
    int pos = 0;
    pos += snprintf(buf + pos, (size_t)(512 - pos),
        "decimal_point=%s;thousands_sep=%s;grouping=%s;int_curr_symbol=%s;currency_symbol=%s;",
        lc->decimal_point ? lc->decimal_point : "",
        lc->thousands_sep ? lc->thousands_sep : "",
        lc->grouping ? lc->grouping : "",
        lc->int_curr_symbol ? lc->int_curr_symbol : "",
        lc->currency_symbol ? lc->currency_symbol : "");
    pos += snprintf(buf + pos, (size_t)(512 - pos),
        "mon_decimal_point=%s;mon_thousands_sep=%s;mon_grouping=%s;positive_sign=%s;negative_sign=%s;",
        lc->mon_decimal_point ? lc->mon_decimal_point : "",
        lc->mon_thousands_sep ? lc->mon_thousands_sep : "",
        lc->mon_grouping ? lc->mon_grouping : "",
        lc->positive_sign ? lc->positive_sign : "",
        lc->negative_sign ? lc->negative_sign : "");
    pos += snprintf(buf + pos, (size_t)(512 - pos),
        "int_frac_digits=%d;frac_digits=%d;p_cs_precedes=%d;p_sep_by_space=%d;n_cs_precedes=%d;n_sep_by_space=%d;p_sign_posn=%d;n_sign_posn=%d",
        lc->int_frac_digits, lc->frac_digits,
        lc->p_cs_precedes, lc->p_sep_by_space,
        lc->n_cs_precedes, lc->n_sep_by_space,
        lc->p_sign_posn, lc->n_sign_posn);
    ax_str_owned_remember(buf, pos);
    ax_str s = ax_str_from_bytes((const uint8_t*)buf, (int64_t)pos);
    return s;
#endif /* AX_FREESTANDING —— locale 裸机桩结束 */
}

/* ================================================================
 * net/http（对标 Go net/http，标准 C11 Socket 实现）
 *
 * 提供 HTTP GET/POST 客户端能力，底层使用标准 C Socket API：
 * - Windows：Winsock2 (<winsock2.h>, <ws2tcpip.h>)
 * - Unix/Linux/macOS：POSIX Socket (<sys/socket.h>, <netdb.h>, <arpa/inet.h>, <unistd.h>)
 *
 * URL 格式：http://host[:port]/path
 * 默认端口：80
 * ================================================================ */

#if defined(AX_FREESTANDING)
/* 裸机：无 socket 原语，HTTP 公开函数返回失败（链接兜底桩） */
ax_str ax_http_get(ax_str url) {
    (void)url;
    return ax_str_empty();
}
ax_str ax_http_post(ax_str url, ax_str content_type, ax_str body) {
    (void)url; (void)content_type; (void)body;
    return ax_str_empty();
}
int ax_http_get_status(ax_str url) {
    (void)url;
    return -1;
}
int ax_http_post_status(ax_str url, ax_str content_type, ax_str body) {
    (void)url; (void)content_type; (void)body;
    return -1;
}
#else /* !AX_FREESTANDING —— hosted 完整实现 */

#if defined(_WIN32)
#pragma comment(lib, "ws2_32.lib")
#endif

/* URL 分解结果：host、port、path */
typedef struct {
    ax_str host;
    ax_str port;
    ax_str path;
} http_url_t;

/* 将 ax_str 转换为以 '\0' 结尾的 C 字符串（调用者负责 ax_free 返回的指针） */
static char* ax_str_to_cstr(ax_str s) {
    char* buf = (char*)ax_alloc(ax_str_len(s) + 1);
    if (!buf) return NULL;
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';
    return buf;
}

/* 解析 URL：http://host[:port]/path
 * 成功返回 1，失败返回 0。host/port/path 均指向 url 内部的子串（不拷贝）。 */
static int http_parse_url(ax_str url, http_url_t* out) {
    const char* p = (const char*)ax_str_data(url);
    int64_t len = ax_str_len(url);
    int64_t i = 0;

    /* 期望以 "http://" 开头（7 个字符） */
    if (len < 8 || memcmp(p, "http://", 7) != 0) return 0;
    i = 7;

    /* 解析 host */
    int64_t host_start = i;
    while (i < len && p[i] != ':' && p[i] != '/' && p[i] != '@') i++;
    out->host = ax_str_make_lit((const uint8_t*)(p + host_start), i - host_start);
    if (ax_str_len(out->host) == 0) return 0;

    /* 可选端口 */
    out->port = ax_str_make_lit((const uint8_t*)"80", 2);
    if (i < len && p[i] == ':') {
        i++; /* 跳过 ':' */
        int64_t port_start = i;
        while (i < len && p[i] >= '0' && p[i] <= '9') i++;
        if (i > port_start) {
            out->port = ax_str_make_lit((const uint8_t*)(p + port_start), i - port_start);
        }
    }

    /* 路径 */
    if (i < len && p[i] == '/') {
        out->path = ax_str_make_lit((const uint8_t*)(p + i), len - i);
    } else {
        out->path = ax_str_make_lit((const uint8_t*)"/", 1);
    }
    return 1;
}

/* 创建 TCP socket 并连接到 host:port，成功返回 socket 描述符，失败返回 -1 */
static int http_connect(const ax_str* host, const ax_str* port) {
#if defined(_WIN32)
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return -1;
#endif

    struct addrinfo hints;
    struct addrinfo* res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;

    char* h = ax_str_to_cstr(*host);
    char* po = ax_str_to_cstr(*port);
    if (!h || !po) {
        ax_free(h);
        ax_free(po);
#if defined(_WIN32)
        WSACleanup();
#endif
        return -1;
    }

    int rc = getaddrinfo(h, po, &hints, &res);
    ax_free(h);
    ax_free(po);
    if (rc != 0) {
#if defined(_WIN32)
        WSACleanup();
#endif
        return -1;
    }

    int sockfd = socket(res->ai_family, res->ai_socktype, res->ai_protocol);
    if (sockfd < 0) {
        freeaddrinfo(res);
#if defined(_WIN32)
        WSACleanup();
#endif
        return -1;
    }

    /* 设置连接超时（秒） */
#if defined(_WIN32)
    DWORD timeout = 10000; /* 10 秒 */
    setsockopt(sockfd, SOL_SOCKET, SO_RCVTIMEO, (const char*)&timeout, sizeof(timeout));
    setsockopt(sockfd, SOL_SOCKET, SO_SNDTIMEO, (const char*)&timeout, sizeof(timeout));
#else
    struct timeval tv;
    tv.tv_sec = 10;
    tv.tv_usec = 0;
    setsockopt(sockfd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    setsockopt(sockfd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
#endif

    if (connect(sockfd, res->ai_addr, (int)res->ai_addrlen) != 0) {
        closesocket(sockfd);
        freeaddrinfo(res);
#if defined(_WIN32)
        WSACleanup();
#endif
        return -1;
    }

    freeaddrinfo(res);
#if defined(_WIN32)
    WSACleanup();
#endif
    return sockfd;
}

/* 向 socket 发送全部数据，失败返回 -1 */
static int http_send_all(int sockfd, const char* buf, int64_t len) {
    int64_t sent = 0;
    while (sent < len) {
        int n = (int)send(sockfd, buf + sent, (size_t)(len - sent), 0);
        if (n <= 0) return -1;
        sent += (int64_t)n;
    }
    return 0;
}

/* 从 socket 读取数据到 ax_str（动态增长），失败返回 NULL */
static ax_str http_recv_all(int sockfd) {
    ax_str result; result = ax_str_empty();
    int64_t cap = 4096;
    uint8_t* buf = (uint8_t*)ax_alloc(cap);
    if (!buf) return result;

    int64_t total = 0;
    uint8_t tmp[2048];
    for (;;) {
        int n = (int)recv(sockfd, tmp, sizeof(tmp), 0);
        if (n <= 0) break; /* EOF 或出错 */
        if (total + n > cap) {
            int64_t new_cap = cap * 2;
            while (new_cap < total + n) new_cap *= 2;
            uint8_t* nb = (uint8_t*)ax_alloc(new_cap);
            if (!nb) { ax_free(buf); return result; }
            memcpy(nb, buf, (size_t)total);
            ax_free(buf);
            buf = nb;
            cap = new_cap;
        }
        memcpy(buf + total, tmp, (size_t)n);
        total += (int64_t)n;
    }

    result = ax_str_from_bytes(buf, total);
    return result;
}

/* 查找响应头与响应体的分隔位置 "\r\n\r\n"，返回分隔符后的索引，未找到返回 -1 */
static int64_t http_find_header_end(const ax_str* resp) {
    const uint8_t* p = ax_str_data(*resp);
    int64_t len = ax_str_len(*resp);
    for (int64_t i = 0; i + 3 < len; i++) {
        if (p[i] == '\r' && p[i+1] == '\n' && p[i+2] == '\r' && p[i+3] == '\n') {
            return i + 4;
        }
    }
    return -1;
}

/* 从响应头中提取 HTTP 状态码（如 "HTTP/1.1 200 OK" -> 200），未找到返回 -1 */
static int http_extract_status(const ax_str* resp) {
    const char* p = (const char*)ax_str_data(*resp);
    int64_t len = ax_str_len(*resp);
    /* 期望以 "HTTP/" 开头 */
    if (len < 9 || memcmp(p, "HTTP/", 5) != 0) return -1;
    int64_t i = 5;
    while (i < len && p[i] != ' ') i++; /* 跳过版本号 */
    if (i >= len || p[i] != ' ') return -1;
    i++; /* 跳过空格 */
    int64_t status_start = i;
    while (i < len && p[i] >= '0' && p[i] <= '9') i++;
    if (i == status_start) return -1;
    int status = 0;
    for (int64_t j = status_start; j < i; j++) {
        status = status * 10 + (int)(p[j] - '0');
    }
    return status;
}

/* 提取响应体：从 header_end 处开始的所有内容 */
static ax_str http_extract_body(const ax_str* resp, int64_t header_end) {
    ax_str body;
    if (header_end < 0 || header_end >= ax_str_len(*resp)) {
        body = ax_str_empty();
        return body;
    }
    body = ax_str_from_bytes(ax_str_data(*resp) + header_end, ax_str_len(*resp) - header_end);
    return body;
}

/* 核心：执行 HTTP 请求，method 为 "GET" 或 "POST"。
 * 成功返回响应完整字符串（含头部和体），失败返回空 ax_str。 */
static ax_str http_request(const char* method, ax_str url, ax_str content_type, ax_str body) {
    ax_str empty; empty = ax_str_empty();

    http_url_t u;
    if (!http_parse_url(url, &u)) return empty;

    char* host = ax_str_to_cstr(u.host);
    char* port = ax_str_to_cstr(u.port);
    char* path = ax_str_to_cstr(u.path);
    if (!host || !port || !path) {
        ax_free(host); ax_free(port); ax_free(path);
        return empty;
    }

    int sockfd = http_connect(&u.host, &u.port);
    ax_free(host); ax_free(port); ax_free(path);
    if (sockfd < 0) return empty;

    /* 构造请求行和请求头 */
    ax_sb sb;
    ax_sb_init(&sb);
    ax_sb_push_cstr(&sb, method);
    ax_sb_push_cstr(&sb, " ");
    ax_sb_push(&sb, u.path);
    ax_sb_push_cstr(&sb, " HTTP/1.1\r\n");
    ax_sb_push_cstr(&sb, "Host: ");
    ax_sb_push(&sb, u.host);
    ax_sb_push_cstr(&sb, "\r\n");
    ax_sb_push_cstr(&sb, "Connection: close\r\n");
    if (ax_str_len(content_type) > 0) {
        ax_sb_push_cstr(&sb, "Content-Type: ");
        ax_sb_push(&sb, content_type);
        ax_sb_push_cstr(&sb, "\r\n");
    }
    if (ax_str_len(body) > 0) {
        char clen[32];
        int n = snprintf(clen, sizeof(clen), "%lld", (long long)ax_str_len(body));
        ax_sb_push_cstr(&sb, "Content-Length: ");
        ax_sb_push_cstr(&sb, clen);
        ax_sb_push_cstr(&sb, "\r\n");
    }
    ax_sb_push_cstr(&sb, "\r\n"); /* 头部结束 */
    if (ax_str_len(body) > 0) {
        ax_sb_push(&sb, body);
    }
    ax_str request = ax_sb_finish(&sb);

    if (http_send_all(sockfd, (const char*)ax_str_data(request), ax_str_len(request)) != 0) {
        closesocket(sockfd);
        return empty;
    }

    ax_str response = http_recv_all(sockfd);
    closesocket(sockfd);
    return response;
}

/* ax_http_get：HTTP GET 请求，返回响应体字符串（ax_str） */
ax_str ax_http_get(ax_str url) {
    ax_str resp = http_request("GET", url, ax_str_empty(), ax_str_empty());
    if (ax_str_len(resp) == 0) return ax_str_empty();
    int64_t header_end = http_find_header_end(&resp);
    ax_str body = http_extract_body(&resp, header_end);
    ax_free((void*)ax_str_data(resp));
    return body;
}

/* ax_http_post：HTTP POST 请求，返回响应体字符串（ax_str） */
ax_str ax_http_post(ax_str url, ax_str content_type, ax_str body) {
    ax_str resp = http_request("POST", url, content_type, body);
    if (ax_str_len(resp) == 0) return ax_str_empty();
    int64_t header_end = http_find_header_end(&resp);
    ax_str rbody = http_extract_body(&resp, header_end);
    ax_free((void*)ax_str_data(resp));
    return rbody;
}

/* ax_http_get_status：HTTP GET 请求，返回 HTTP 状态码，失败返回 -1 */
int ax_http_get_status(ax_str url) {
    ax_str resp = http_request("GET", url, ax_str_empty(), ax_str_empty());
    if (ax_str_len(resp) == 0) return -1;
    int status = http_extract_status(&resp);
    ax_free((void*)ax_str_data(resp));
    return status;
}

/* ax_http_post_status：HTTP POST 请求，返回 HTTP 状态码，失败返回 -1 */
int ax_http_post_status(ax_str url, ax_str content_type, ax_str body) {
    ax_str resp = http_request("POST", url, content_type, body);
    if (ax_str_len(resp) == 0) return -1;
    int status = http_extract_status(&resp);
    ax_free((void*)ax_str_data(resp));
    return status;
}

#endif /* !AX_FREESTANDING —— net/http hosted 完整实现结束 */


/* ================================================================
 * P6 异步编程：ax_future_t 运行时实现
 * 平台无关，仅依赖 C11 标准原子操作（<stdatomic.h>，经 axrt.h 引入）。
 * ================================================================ */

/* 平台无关的 CPU 让渡：自旋等待时让出时间片，避免占满 CPU。
 * - Windows：SwitchToThread()
 * - POSIX：sched_yield()
 * - 裸机/无 OS：空转（P4 阶段可接入 WFI/WFE 等） */
static inline void ax_yield_cpu(void) {
#if defined(_WIN32)
    SwitchToThread();          /* Windows：让出当前 CPU 时间片 */
#elif !defined(AX_FREESTANDING)
    sched_yield();             /* POSIX：让出 CPU */
#else
    (void)0;                   /* 裸机：暂无 OS 调度，空转 */
#endif
}

ax_future* ax_future_create(int64_t data_size) {
    if (data_size < 0) data_size = 0;
    size_t total = sizeof(ax_future) + (size_t)data_size;
    ax_future* f = (ax_future*)ax_alloc((int64_t)total);
    if (!f) ax_oom();
    atomic_store(&f->done, 0);
    f->data_size = data_size;
    f->result_size = 0;
    f->resume = NULL;
    /* 用户数据区零初始化 */
    memset(f->data, 0, (size_t)data_size);
    return f;
}

void ax_future_set_resume(ax_future* f, void (*resume)(ax_future*)) {
    if (f) f->resume = resume;
}

int ax_future_is_done(ax_future* f) {
    return atomic_load(&f->done) != 0;
}

void ax_future_complete(ax_future* f, const void* result, int64_t result_size) {
    if (atomic_load(&f->done)) return;
    if (result && result_size > 0 && result_size <= f->data_size) {
        memcpy(f->data, result, (size_t)result_size);
        f->result_size = result_size;
    }
    atomic_store(&f->done, 1);
}

void ax_future_result(ax_future* f, void* out) {
    /* 阻塞等待直至完成：自旋 + 线程让渡，避免占满 CPU */
    while (!atomic_load(&f->done)) {
        ax_yield_cpu();
    }
    if (out && f->result_size > 0) {
        memcpy(out, f->data, (size_t)f->result_size);
    }
}

void ax_future_result_int(ax_future* f, int64_t* out) {
    /* 阻塞等待直至完成：自旋 + 线程让渡，避免占满 CPU */
    while (!atomic_load(&f->done)) {
        ax_yield_cpu();
    }
    if (out && f->result_size > 0 && f->result_size <= (int64_t)sizeof(int64_t)) {
        memcpy(out, f->data, (size_t)f->result_size);
    } else if (out) {
        *out = 0;
    }
}

/* ---------------- P4 协程调度器 ----------------
 * 协作式调度器：维护就绪队列，支持挂起/恢复协程。
 * - ax_sched_yield(f)：将当前 future 让渡到就绪队列，供调度器稍后恢复。
 * - ax_sched_run()：从就绪队列取出 future 并调用其 resume 函数继续执行。
 * 适用于 async/await 上下文：当 await 子 future 未完成时，挂起当前协程，
 * 调度器切换到其他就绪协程，避免阻塞 OS 线程。 */
#define AX_SCHED_READY_MAX 4096
static ax_future* ax_sched_ready[AX_SCHED_READY_MAX];
static int ax_sched_ready_head = 0;   /* 环形队列头下标 */
static int ax_sched_ready_count = 0;  /* 当前元素数 */

void ax_sched_yield(ax_future* f) {
    if (!f) return;
    if (ax_sched_ready_count < AX_SCHED_READY_MAX) {
        int tail = (ax_sched_ready_head + ax_sched_ready_count) % AX_SCHED_READY_MAX;
        ax_sched_ready[tail] = f;
        ax_sched_ready_count++;
    } else {
        ax_sched_ready[ax_sched_ready_head] = f;
        ax_sched_ready_head = (ax_sched_ready_head + 1) % AX_SCHED_READY_MAX;
    }
}

void ax_sched_run(void) {
    while (ax_sched_ready_count > 0) {
        /* 环形队列出队：O(1)，无需整体元素前移 */
        ax_future* fut = ax_sched_ready[ax_sched_ready_head];
        ax_sched_ready_head = (ax_sched_ready_head + 1) % AX_SCHED_READY_MAX;
        ax_sched_ready_count--;
        if (!fut) continue;
        if (fut->resume) {
            fut->resume(fut);
        }
    }
}

void ax_await(ax_future** f) {
    if (!f || !*f) return;
    /* 非 async 上下文的阻塞等待：自旋 + 调度器驱动 + 线程让渡。
     * ax_sched_run() 将就绪队列中的协程恢复执行，把嵌套 await 的 C 栈递归
     * 转为调度器的 while 迭代，避免深度递归导致栈溢出。 */
    while (!ax_future_is_done(*f)) {
        ax_sched_run();
        ax_yield_cpu();
    }
}

void ax_future_destroy(ax_future* f) {
    if (!f) return;
    ax_free(f);
}


