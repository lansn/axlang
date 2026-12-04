/* axrt_bm.c —— 裸机（AX_FREESTANDING）运行时基础层（GAP-ANALYSIS A1）
 *
 * -nostdlib 下链接所需的最小 C 库桩。纯标准 C11，无 OS 头文件依赖。
 *
 * 提供：
 *   1. 静态堆 bump 分配器（malloc/free/calloc/realloc）——ax_alloc/ax_free
 *      的底层；堆大小经 -DAX_BM_HEAP_SIZE=<字节> 覆盖（默认 64 KiB）。
 *      free 为 no-op（bump 语义：释放只能整堆重置 ax_bm_heap_reset()）。
 *   2. gcc 内联化结构体拷贝/清零时会发调用的 mem 原语
 *      （memcpy/memmove/memset/memcmp）与常用 str 原语
 *      （strlen/strcmp/strncmp/strcpy）。
 *   3. trap 路径（axrt_core.c）引用的 stdio 家族桩
 *      （fprintf/printf/vsnprintf/snprintf/fflush）——输出经控制台钩子；
 *      钩子默认空实现，用户在启动早期调用 ax_bm_set_console_write()
 *      接入 UART/semihosting。
 *   4. exit/abort 桩——默认死循环并记录退出码（ax_bm_exit_code() 可查），
 *      用户可经 ax_bm_set_exit_hook() 接入 semihosting 退出。
 *   5. hosted main 包装引用的 ax_console_utf8 / ax_os_set_args 桩。
 *
 * 输出钩子签名：void (*)(const char* s, unsigned n)
 */

#include "axrt.h"
#include <stdarg.h>

/* ================================================================
 * 钩子（函数指针注册，标准 C11，无 __attribute__((weak))）
 * ================================================================ */

typedef void (*ax_bm_write_fn)(const char* s, unsigned n);
typedef void (*ax_bm_exit_fn)(int code);

static ax_bm_write_fn g_bm_write = 0;
static ax_bm_exit_fn g_bm_exit_hook = 0;
static int g_bm_exit_code = 0;

void ax_bm_set_console_write(ax_bm_write_fn fn) { g_bm_write = fn; }
void ax_bm_set_exit_hook(ax_bm_exit_fn fn) { g_bm_exit_hook = fn; }
int ax_bm_exit_code(void) { return g_bm_exit_code; }

static void bm_emit(const char* s, unsigned n) {
    if (g_bm_write) g_bm_write(s, n);
}

/* 公共输出入口：axrt_core.c 的 ax_write_stdout/ax_write_stderr 裸机分支
 * 经此走控制台钩子（与 printf/fprintf 桩同一路径）。钩子未注册时静默丢弃。 */
void ax_bm_write_console(const char* s, unsigned n) {
    bm_emit(s, n);
}

static void bm_emit_cstr(const char* s) {
    if (!s) return;
    unsigned n = 0;
    while (s[n]) n++;
    bm_emit(s, n);
}

/* ================================================================
 * 静态堆 bump 分配器
 * ================================================================ */

#ifndef AX_BM_HEAP_SIZE
#define AX_BM_HEAP_SIZE (64 * 1024)
#endif

static unsigned char g_bm_heap[AX_BM_HEAP_SIZE];
static unsigned long g_bm_used = 0;

void ax_bm_heap_reset(void) { g_bm_used = 0; }

unsigned long ax_bm_heap_used(void) { return g_bm_used; }
unsigned long ax_bm_heap_size(void) { return (unsigned long)AX_BM_HEAP_SIZE; }

/* 对齐到 16 字节（ARM AAPCS 堆对齐要求 8，取 16 兼容 SIMD 加载） */
#define BM_ALIGN 16u

void* malloc(size_t n) {
    unsigned long start = (g_bm_used + (BM_ALIGN - 1)) & ~(unsigned long)(BM_ALIGN - 1);
    unsigned long need = start + (unsigned long)n;
    if (n > 0 && need > AX_BM_HEAP_SIZE) {
        return 0; /* ax_alloc 检测到 NULL 走 ax_oom（R100） */
    }
    g_bm_used = need;
    return g_bm_heap + start;
}

void free(void* p) {
    (void)p; /* bump 语义：释放为 no-op；整堆重置用 ax_bm_heap_reset() */
}

void* calloc(size_t n, size_t sz) {
    size_t total = n * sz;
    void* p = malloc(total);
    if (p) memset(p, 0, total);
    return p;
}

void* realloc(void* p, size_t n) {
    /* bump 语义：新块拷贝旧内容，旧块就地废弃（无法回收） */
    if (!p) return malloc(n);
    /* 旧块大小不可知：按堆尾部推断（p 之后已分配大小） */
    unsigned long off = (unsigned long)((unsigned char*)p - g_bm_heap);
    size_t old = (size_t)(g_bm_used - off);
    void* q = malloc(n);
    if (q) {
        size_t k = old < n ? old : n;
        memcpy(q, p, k);
    }
    return q;
}

/* ================================================================
 * mem / str 原语（gcc 结构体拷贝、清零会内联发出调用）
 * ================================================================ */

void* memcpy(void* dst, const void* src, size_t n) {
    unsigned char* d = (unsigned char*)dst;
    const unsigned char* s = (const unsigned char*)src;
    while (n--) *d++ = *s++;
    return dst;
}

void* memmove(void* dst, const void* src, size_t n) {
    unsigned char* d = (unsigned char*)dst;
    const unsigned char* s = (const unsigned char*)src;
    if (d == s || n == 0) return dst;
    if (d < s) {
        while (n--) *d++ = *s++;
    } else {
        d += n;
        s += n;
        while (n--) *--d = *--s;
    }
    return dst;
}

void* memset(void* dst, int c, size_t n) {
    unsigned char* d = (unsigned char*)dst;
    while (n--) *d++ = (unsigned char)c;
    return dst;
}

int memcmp(const void* a, const void* b, size_t n) {
    const unsigned char* x = (const unsigned char*)a;
    const unsigned char* y = (const unsigned char*)b;
    while (n--) {
        if (*x != *y) return (int)*x - (int)*y;
        x++;
        y++;
    }
    return 0;
}

size_t strlen(const char* s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}

int strcmp(const char* a, const char* b) {
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return (int)(unsigned char)*a - (int)(unsigned char)*b;
}

int strncmp(const char* a, const char* b, size_t n) {
    while (n && *a && *a == *b) {
        a++;
        b++;
        n--;
    }
    if (n == 0) return 0;
    return (int)(unsigned char)*a - (int)(unsigned char)*b;
}

char* strcpy(char* dst, const char* src) {
    char* d = dst;
    while ((*d++ = *src++) != '\0') { }
    return dst;
}

/* ================================================================
 * mini printf（trap 路径的 vsnprintf / fprintf 所需）
 * 支持：%d %i %u %x %X %c %s %p %o %% 与长度修饰 l/ll/z，
 * 不支持浮点与宽度/精度指定（trap 消息用不到）。
 * ================================================================ */

static void bm_out_char(char* buf, unsigned cap, unsigned* len, char c) {
    if (*len + 1 < cap) buf[*len] = c;
    (*len)++;
}

static void bm_out_str(char* buf, unsigned cap, unsigned* len, const char* s) {
    if (!s) s = "(null)";
    while (*s) bm_out_char(buf, cap, len, *s++);
}

static void bm_out_unsigned(char* buf, unsigned cap, unsigned* len,
                            unsigned long long v, unsigned base, int upper) {
    char tmp[24];
    const char* digits = upper ? "0123456789ABCDEF" : "0123456789abcdef";
    int i = 0;
    if (v == 0) tmp[i++] = '0';
    while (v) {
        tmp[i++] = digits[v % base];
        v /= base;
    }
    while (i--) bm_out_char(buf, cap, len, tmp[i]);
}

static void bm_out_signed(char* buf, unsigned cap, unsigned* len, long long v) {
    unsigned long long u;
    if (v < 0) {
        bm_out_char(buf, cap, len, '-');
        u = (unsigned long long)(-(v + 1)) + 1u;
    } else {
        u = (unsigned long long)v;
    }
    bm_out_unsigned(buf, cap, len, u, 10, 0);
}

static int bm_vsnprintf_impl(char* buf, unsigned cap, const char* fmt, va_list ap) {
    unsigned len = 0;
    for (; *fmt; fmt++) {
        if (*fmt != '%') {
            bm_out_char(buf, cap, &len, *fmt);
            continue;
        }
        fmt++;
        /* 长度修饰 */
        int longs = 0;
        int zmod = 0;
        for (;;) {
            if (*fmt == 'l') { longs++; fmt++; }
            else if (*fmt == 'z') { zmod = 1; fmt++; }
            else break;
        }
        char spec = *fmt;
        switch (spec) {
            case 'd': case 'i': {
                long long v;
                if (longs >= 2) v = va_arg(ap, long long);
                else if (longs == 1) v = (long long)va_arg(ap, long);
                else if (zmod) v = (long long)va_arg(ap, ptrdiff_t);
                else v = (long long)va_arg(ap, int);
                bm_out_signed(buf, cap, &len, v);
                break;
            }
            case 'u': {
                unsigned long long v;
                if (longs >= 2) v = va_arg(ap, unsigned long long);
                else if (longs == 1) v = (unsigned long long)va_arg(ap, unsigned long);
                else if (zmod) v = (unsigned long long)va_arg(ap, size_t);
                else v = (unsigned long long)va_arg(ap, unsigned int);
                bm_out_unsigned(buf, cap, &len, v, 10, 0);
                break;
            }
            case 'x': case 'X': {
                unsigned long long v;
                if (longs >= 2) v = va_arg(ap, unsigned long long);
                else if (longs == 1) v = (unsigned long long)va_arg(ap, unsigned long);
                else if (zmod) v = (unsigned long long)va_arg(ap, size_t);
                else v = (unsigned long long)va_arg(ap, unsigned int);
                bm_out_unsigned(buf, cap, &len, v, 16, spec == 'X');
                break;
            }
            case 'o': {
                unsigned long long v;
                if (longs >= 2) v = va_arg(ap, unsigned long long);
                else if (longs == 1) v = (unsigned long long)va_arg(ap, unsigned long);
                else v = (unsigned long long)va_arg(ap, unsigned int);
                bm_out_unsigned(buf, cap, &len, v, 8, 0);
                break;
            }
            case 'c': {
                char c = (char)va_arg(ap, int);
                bm_out_char(buf, cap, &len, c);
                break;
            }
            case 's': {
                const char* s = va_arg(ap, const char*);
                bm_out_str(buf, cap, &len, s);
                break;
            }
            case 'p': {
                void* p = va_arg(ap, void*);
                bm_out_str(buf, cap, &len, "0x");
                bm_out_unsigned(buf, cap, &len, (unsigned long long)p, 16, 0);
                break;
            }
            case '%': {
                bm_out_char(buf, cap, &len, '%');
                break;
            }
            case '\0': {
                fmt--;
                break;
            }
            default: {
                bm_out_char(buf, cap, &len, '%');
                bm_out_char(buf, cap, &len, spec);
                break;
            }
        }
    }
    if (cap > 0) {
        unsigned term = len < cap ? len : cap - 1;
        buf[term] = '\0';
    }
    return (int)len;
}

int vsnprintf(char* buf, size_t cap, const char* fmt, va_list ap) {
    return bm_vsnprintf_impl(buf, (unsigned)cap, fmt, ap);
}

int snprintf(char* buf, size_t cap, const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int r = bm_vsnprintf_impl(buf, (unsigned)cap, fmt, ap);
    va_end(ap);
    return r;
}

int printf(const char* fmt, ...) {
    char tmp[512];
    va_list ap;
    va_start(ap, fmt);
    int r = bm_vsnprintf_impl(tmp, sizeof tmp, fmt, ap);
    va_end(ap);
    unsigned n = (unsigned)r < sizeof tmp - 1 ? (unsigned)r : sizeof tmp - 1;
    bm_emit(tmp, n);
    return r;
}

int fprintf(FILE* stream, const char* fmt, ...) {
    (void)stream; /* 裸机统一走控制台钩子 */
    char tmp[512];
    va_list ap;
    va_start(ap, fmt);
    int r = bm_vsnprintf_impl(tmp, sizeof tmp, fmt, ap);
    va_end(ap);
    unsigned n = (unsigned)r < sizeof tmp - 1 ? (unsigned)r : sizeof tmp - 1;
    bm_emit(tmp, n);
    return r;
}

int vprintf(const char* fmt, va_list ap) {
    char tmp[512];
    int r = bm_vsnprintf_impl(tmp, sizeof tmp, fmt, ap);
    unsigned n = (unsigned)r < sizeof tmp - 1 ? (unsigned)r : sizeof tmp - 1;
    bm_emit(tmp, n);
    return r;
}

int fflush(FILE* stream) {
    (void)stream;
    return 0;
}

/* ================================================================
 * exit / abort
 * ================================================================ */

void exit(int code) {
    g_bm_exit_code = code;
    if (g_bm_exit_hook) {
        g_bm_exit_hook(code);
    }
    /* 默认：死循环等待调试器/复位 */
    for (;;) { }
}

void abort(void) {
    g_bm_exit_code = 134;
    bm_emit_cstr("axlang: abort\n");
    if (g_bm_exit_hook) g_bm_exit_hook(134);
    for (;;) { }
}

/* ================================================================
 * hosted main 包装引用的 OS 桩（os/axrt_os.c 不参与裸机编译）
 * ================================================================ */

void ax_console_utf8(void) { /* 裸机无需控制台代码页切换 */ }

static ax_arr g_bm_os_args;

void ax_os_set_args(ax_arr* args) {
    if (args) g_bm_os_args = *args; /* 浅拷贝，与 os/axrt_os.c 语义一致 */
}

ax_arr ax_os_args(void) { return g_bm_os_args; }

/* ================================================================
 * 同步/线程原语 trap 桩（链接兜底）
 * 裸机运行时子集不含 axrt_sync.c（依赖 pthread）——用户若在裸机程序
 * 引用 std.sync/thread/WaitGroup 等，链接期由本节兜底，运行期 trap。
 * ================================================================ */

static void bm_no_os(void) {
    ax_trap(R_PANIC, "<baremetal>", 0, 0, "%s",
            "OS primitives (threads/sync) unavailable on bare-metal target");
}

void ax_mutex_lock(ax_mutex* m) { (void)m; bm_no_os(); }
void ax_mutex_unlock(ax_mutex* m) { (void)m; bm_no_os(); }
void ax_rwmutex_lock(ax_rwmutex* rw) { (void)rw; bm_no_os(); }
void ax_rwmutex_unlock(ax_rwmutex* rw) { (void)rw; bm_no_os(); }
void ax_rwmutex_rlock(ax_rwmutex* rw) { (void)rw; bm_no_os(); }
void ax_rwmutex_runlock(ax_rwmutex* rw) { (void)rw; bm_no_os(); }
void ax_waitgroup_add(ax_waitgroup* wg, int64_t delta) { (void)wg; (void)delta; bm_no_os(); }
void ax_waitgroup_done(ax_waitgroup* wg) { (void)wg; bm_no_os(); }
void ax_waitgroup_wait(ax_waitgroup* wg) { (void)wg; bm_no_os(); }
void ax_once_do(ax_once* o) { (void)o; bm_no_os(); }
void ax_semaphore_init(ax_semaphore* s, int64_t initial_count) { (void)s; (void)initial_count; bm_no_os(); }
void ax_semaphore_acquire(ax_semaphore* s) { (void)s; bm_no_os(); }
int  ax_semaphore_try_acquire(ax_semaphore* s) { (void)s; bm_no_os(); return 0; }
void ax_semaphore_release(ax_semaphore* s) { (void)s; bm_no_os(); }
void ax_channel_init(ax_channel* ch, int64_t cap) { (void)ch; (void)cap; bm_no_os(); }
int  ax_channel_send(ax_channel* ch, int64_t v) { (void)ch; (void)v; bm_no_os(); return 0; }
int  ax_channel_try_send(ax_channel* ch, int64_t v) { (void)ch; (void)v; bm_no_os(); return 0; }
int64_t ax_channel_receive(ax_channel* ch) { (void)ch; bm_no_os(); return 0; }
int  ax_channel_try_receive(ax_channel* ch, int64_t* out) { (void)ch; (void)out; bm_no_os(); return 0; }
void ax_channel_close(ax_channel* ch) { (void)ch; bm_no_os(); }
int  ax_channel_closed(ax_channel* ch) { (void)ch; bm_no_os(); return 0; }
int64_t ax_channel_len(ax_channel* ch) { (void)ch; bm_no_os(); return 0; }
int64_t ax_channel_cap(ax_channel* ch) { (void)ch; bm_no_os(); return 0; }
void ax_thread_join(ax_thread* t) { (void)t; bm_no_os(); }
