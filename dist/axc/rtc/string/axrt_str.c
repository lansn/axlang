/* axrt_str.c -- axlang 运行时模块 */
#include "axrt.h"
#include "axrt_internal.h"


/* ================================================================ UTF-8 */
static int u8_decode(const uint8_t* p, int64_t len, int32_t* cp) {
/* ax_str_raw(s)：安全获取 ax_str 的字节数据指针，直接访问原始参数字段，
 * 避免 ax_str_data 按值传参导致的栈帧复用（同一函数内对两个 ax_str
 * 先后调用 ax_str_data 时，第二次会覆盖第一次的栈位置，导致两个
 * 指针指向同一内存，memcmp 比自身）。 */
#define AX_STR_RAW(s) ((ax_str_is_heap(s) ? (s).heap : (const uint8_t*)((const char*)&(s) + offsetof(ax_str, buf))))
    if (len <= 0) return 0;
    uint8_t c = p[0];
    if (c < 0x80) { *cp = c; return 1; }
    if ((c & 0xE0) == 0xC0 && len >= 2) {
        *cp = ((c & 0x1F) << 6) | (p[1] & 0x3F);
        return 2;
    }
    if ((c & 0xF0) == 0xE0 && len >= 3) {
        *cp = ((c & 0x0F) << 12) | ((p[1] & 0x3F) << 6) | (p[2] & 0x3F);
        return 3;
    }
    if ((c & 0xF8) == 0xF0 && len >= 4) {
        *cp = ((c & 0x07) << 18) | ((p[1] & 0x3F) << 12) |
              ((p[2] & 0x3F) << 6) | (p[3] & 0x3F);
        return 4;
    }
    *cp = 0xFFFD;
    return 1;
}


static int u8_encode(int32_t cp, uint8_t out[4]) {
    if (cp < 0 || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)) return 0;
    if (cp < 0x80) { out[0] = (uint8_t)cp; return 1; }
    if (cp < 0x800) {
        out[0] = (uint8_t)(0xC0 | (cp >> 6));
        out[1] = (uint8_t)(0x80 | (cp & 0x3F));
        return 2;
    }
    if (cp < 0x10000) {
        out[0] = (uint8_t)(0xE0 | (cp >> 12));
        out[1] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
        out[2] = (uint8_t)(0x80 | (cp & 0x3F));
        return 3;
    }
    out[0] = (uint8_t)(0xF0 | (cp >> 18));
    out[1] = (uint8_t)(0x80 | ((cp >> 12) & 0x3F));
    out[2] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
    out[3] = (uint8_t)(0x80 | (cp & 0x3F));
    return 4;
}

/* ================================================================ 字符串 */

/* ================================================================
   自有字符串缓冲区登记表 —— `free(s)` 的安全网
   ------------------------------------------------------------
   ax_str 是「p + len」的值类型视图：字面量指向只读段（AX_S 宏），
   运行时产生的串指向 ax_str_from_bytes 分配的堆缓冲区，此外还有
   大量指向他人缓冲区中段的临时视图。仅凭 p 无法判断能否释放：
   若仅比较指针，索引 0 处的 view（ax_str_data(out) == ax_str_data(s)）会误被当作整个
   buffer 释放，导致 use-after-free（math_big 长除法循环即此因）。
   因此登记表在 from_bytes 分配时记下 (缓冲区指针, 长度) 对，
   ax_str_free 仅在 指针且长度 均匹配时才释放：
     - 字面量 / 视图   → 不在册或长度不匹配 → 空操作（绝不会 free 错内存）
     - 堆缓冲区       → 指针+长度均匹配 → 注销并 free；二次 free 查不到 → 空操作
   释放后把 s 置空：引用同一缓冲区的其他视图再 free 时同样安全，
   且悬垂引用退化为空串。
   ax_free 统一走 ax_str_owned_forget 注销（仅按指针，长度不限），
   任何释放路径都不会在表里留下悬空登记。arena.adopt 收养的块同样注销
   （改由 arena 统一释放，free(s) 对它退化为空操作）。
   开放寻址哈希表 + 平台锁；开销为每次串分配/释放各一次 O(1) 操作，
   相对 malloc 本身可忽略。表内部使用裸 malloc/free（属分配器元数据，
   不能走 ax_alloc/ax_free，否则在持锁路径上重入自锁）。
   ================================================================ */
#if defined(_WIN32)
static SRWLOCK ax_strreg_lock = SRWLOCK_INIT;
#define AX_STRREG_LOCK()   AcquireSRWLockExclusive(&ax_strreg_lock)
#define AX_STRREG_UNLOCK() ReleaseSRWLockExclusive(&ax_strreg_lock)
#elif defined(AX_FREESTANDING)
/* 裸机单线程：登记表锁退化为空操作（并发原语在裸机下直接 trap）。 */
#define AX_STRREG_LOCK()   (void)0
#define AX_STRREG_UNLOCK() (void)0
#else
static pthread_mutex_t ax_strreg_lock = PTHREAD_MUTEX_INITIALIZER;
#define AX_STRREG_LOCK()   pthread_mutex_lock(&ax_strreg_lock)
#define AX_STRREG_UNLOCK() pthread_mutex_unlock(&ax_strreg_lock)
#endif

#define AX_STRREG_DEAD ((const void*)(uintptr_t)1)  /* 删除墓碑 */

typedef struct { const void* p; int64_t len; } ax_strreg_entry;

static ax_strreg_entry* ax_strreg_tab = NULL;  /* 开放寻址槽表，每槽存 (ptr, len) */
static int64_t ax_strreg_cap = 0;              /* 槽位数（2 的幂） */
static int64_t ax_strreg_used = 0;             /* 占用槽（活条目 + 墓碑） */

static uint64_t ax_strreg_hash(const void* p) {
    uint64_t x = (uint64_t)(uintptr_t)p;
    x ^= x >> 33;
    x *= UINT64_C(0xff51afd7ed558ccd);
    x ^= x >> 33;
    return x;
}

/* 取锁后使用：按指针找到槽位返回下标，未命中返回 -1（不比较长度） */
static int64_t ax_strreg_find_ptr(const void* p) {
    if (ax_strreg_cap == 0) return -1;
    int64_t mask = ax_strreg_cap - 1;
    int64_t i = (int64_t)(ax_strreg_hash(p) & (uint64_t)mask);
    while (ax_strreg_tab[i].p != NULL) {
        if (ax_strreg_tab[i].p == p) return i;
        i = (i + 1) & mask;
    }
    return -1;
}

/* 取锁后使用：按 (指针, 长度) 注销，命中返回 1 并置墓碑。仅在两者均匹配时才注销，
   从而避免 index-0 view（p 相等但 len 较小）误释放整个 buffer。 */
static int ax_strreg_take_len(const void* p, int64_t len) {
    int64_t i = ax_strreg_find_ptr(p);
    if (i < 0) return 0;
    if (ax_strreg_tab[i].len != len) return 0;
    ax_strreg_tab[i].p = AX_STRREG_DEAD;
    ax_strreg_tab[i].len = 0;
    return 1;
}

/* 取锁后使用：按指针注销（长度不限），命中返回 1 并置墓碑。供 ax_free 调用。 */
static int ax_strreg_forget_ptr(const void* p) {
    int64_t i = ax_strreg_find_ptr(p);
    if (i < 0) return 0;
    ax_strreg_tab[i].p = AX_STRREG_DEAD;
    ax_strreg_tab[i].len = 0;
    return 1;
}

/* 取锁后使用：扩容重建（墓碑随重建清除） */
static void ax_strreg_grow(void) {
    int64_t nc = ax_strreg_cap ? ax_strreg_cap * 2 : 1024;
    ax_strreg_entry* nt = (ax_strreg_entry*)calloc((size_t)nc, sizeof(ax_strreg_entry));
    if (!nt) ax_oom();
    int64_t nl = 0;
    for (int64_t i = 0; i < ax_strreg_cap; i++) {
        if (ax_strreg_tab[i].p && ax_strreg_tab[i].p != AX_STRREG_DEAD) {
            int64_t j = (int64_t)(ax_strreg_hash(ax_strreg_tab[i].p) & (uint64_t)(nc - 1));
            while (nt[j].p != NULL) j = (j + 1) & (nc - 1);
            nt[j] = ax_strreg_tab[i];
            nl++;
        }
    }
    free((void*)ax_strreg_tab);
    ax_strreg_tab = nt;
    ax_strreg_cap = nc;
    ax_strreg_used = nl;
}

void ax_str_owned_remember(const void* p, int64_t len) {
    if (!p) return;
    AX_STRREG_LOCK();
    if (ax_strreg_cap == 0 || (ax_strreg_used + 1) * 10 >= ax_strreg_cap * 7) {
        ax_strreg_grow();
    }
    int64_t mask = ax_strreg_cap - 1;
    int64_t i = (int64_t)(ax_strreg_hash(p) & (uint64_t)mask);
    while (ax_strreg_tab[i].p && ax_strreg_tab[i].p != AX_STRREG_DEAD) {
        i = (i + 1) & mask;
    }
    if (ax_strreg_tab[i].p == NULL) ax_strreg_used++;
    ax_strreg_tab[i].p = (const void*)p;
    ax_strreg_tab[i].len = len;
    AX_STRREG_UNLOCK();
}

void ax_str_owned_forget(const void* p) {
    if (!p || ax_strreg_cap == 0) return;
    AX_STRREG_LOCK();
    (void)ax_strreg_forget_ptr(p);
    AX_STRREG_UNLOCK();
}

void ax_str_free(ax_str* s) {
    if (!s || ax_str_is_inline(*s)) return; /* 内嵌模式：无堆缓冲，空操作 */
    if (ax_str_len(*s) <= 0 || !s->heap) return;
    void* p = (void*)s->heap;
    int owned;
    AX_STRREG_LOCK();
    owned = ax_strreg_take_len(p, ax_str_len(*s));  /* 仅在指针+长度均匹配时才释放 */
    AX_STRREG_UNLOCK();
    if (owned) ax_free(p);
    /* 无论是否在册都置空：若是视图，把悬垂引用变成空串 */
    s->tag = 0;
    /* buf 自动全 0（tag=0 已表征空串） */
}

ax_str ax_str_from_bytes(const uint8_t* p, int64_t n) {
    if (n <= 0) return ax_str_empty();
    if (n <= AX_STR_SSO_MAX) return ax_str_make_inline(p, n); /* 短字符串：内嵌，无 malloc */
    uint8_t* q = (uint8_t*)ax_alloc(n + 1);
    memcpy(q, p, (size_t)n);
    q[n] = 0;
    ax_str_owned_remember(q, n);
    return ax_str_make_heap(q, n); /* 长字符串：堆分配 + 登记 */
}

/* 深拷贝字符串（copy 语义赋值/容器元素入存用）：新缓冲登记在册，
   源与目标各持独立缓冲，作用域 drop 互不影响。空串/空视图原样返回。*/
ax_str ax_str_dup(ax_str s) {
    if (ax_str_len(s) <= 0) return ax_str_empty();
    return ax_str_from_bytes(ax_str_data(s), ax_str_len(s));
}


ax_str ax_str_from_cstr(const char* s) {
    if (!s) return ax_str_empty();
    return ax_str_from_bytes((const uint8_t*)s, (int64_t)strlen(s));
}

/* 让控制台按 UTF-8 解释收发字节。
   Windows 控制台默认用系统 ANSI 代码页（中文系统是 936/GBK），而 axlang 的字符串
   内部统一是 UTF-8 字节，直接 fwrite 出去会被控制台按 GBK 解释成乱码。
   这里在程序启动时把控制台的输出/输入代码页切到 UTF-8，并登记 atexit 恢复原值
   （ax_trap 走 exit(2)，同样会触发恢复）。
   只在真正连着控制台时切换：重定向到文件或管道时字节原样写出，不做任何干预，
   保证 `axc run x.ax > out.txt` 与测试里的逐字节比对不受影响。 */




int64_t ax_str_len_cp(ax_str s) {
    int64_t i = 0, n = 0, len = ax_str_len(s);
    const uint8_t* data = ax_str_data(s);
    while (i < len) {
        int32_t cp;
        int k = u8_decode(data + i, len - i, &cp);
        if (k <= 0) break;
        i += k;
        n++;
    }
    return n;
}




/* ax_str_byte_at：返回 s 中索引 i 处的字节值（0~255），越界返回 -1。
 * 面向 freestanding/裸机场景：无 UTF-8 解码、无堆分配、O(1)，可直接用于
 * 逐字节遍历字符串（配合 std.string.len 使用），无需 ax_str 输出指针。 */




ax_str ax_str_concat(ax_str a, ax_str b) {
    /* 契约：返回独立持有的新缓冲（或静态空串）。空操作数不能别名返回
       另一侧——调用方（含 codegen 释放模式）随后会释放操作数临时，
       别名会变悬垂（math_big 数字拼接非确定错乱即此因）。 */
    int64_t la = ax_str_len(a), lb = ax_str_len(b);
    if (la == 0) return ax_str_dup(b);
    if (lb == 0) return ax_str_dup(a);
    int64_t total = la + lb;
    if (total <= AX_STR_SSO_MAX) {
        /* 短字符串：内嵌，无 malloc */
        uint8_t buf[AX_STR_SSO_MAX];
        memcpy(buf, AX_STR_RAW(a), (size_t)la);
        memcpy(buf + la, AX_STR_RAW(b), (size_t)lb);
        return ax_str_make_inline(buf, total);
    }
    uint8_t* q = (uint8_t*)ax_alloc(total + 1);
    memcpy(q, AX_STR_RAW(a), (size_t)la);
    memcpy(q + la, AX_STR_RAW(b), (size_t)lb);
    q[total] = 0;
    ax_str_owned_remember(q, total);
    return ax_str_make_heap(q, total);
}

/* ---------------- arena 版本的字符串拼接 ----------------
 * 结果缓冲区在 arena 内 bump 分配，不 ax_free（由 arena_free 一次性回收）。
 * 短结果（≤SSO_MAX）走内嵌，不触碰 arena。长结果走 arena 堆，不登记 owned 表，
 * 调用者不应对返回值调用 ax_str_free（arena 统一回收）。 */
ax_str ax_str_concat_arena(ax_arena* ar, ax_str a, ax_str b) {
    int64_t la = ax_str_len(a), lb = ax_str_len(b);
    if (la == 0) return b;
    if (lb == 0) return a;
    int64_t total = la + lb;
    if (total <= AX_STR_SSO_MAX) {
        uint8_t buf[AX_STR_SSO_MAX];
        memcpy(buf, AX_STR_RAW(a), (size_t)la);
        memcpy(buf + la, AX_STR_RAW(b), (size_t)lb);
        return ax_str_make_inline(buf, total);
    }
    uint8_t* q = (uint8_t*)ax_arena_alloc(ar, total + 1);
    memcpy(q, AX_STR_RAW(a), (size_t)la);
    memcpy(q + la, AX_STR_RAW(b), (size_t)lb);
    q[total] = 0;
    /* 不 ax_str_owned_remember：arena 内存由 arena_free 统一回收 */
    return ax_str_make_heap(q, total);
}










int ax_str_at(ax_str s, int64_t i, ax_str* out) {
    if (i < 0) return 1;
    int64_t pos = 0, len = ax_str_len(s);
    const uint8_t* data = ax_str_data(s);
    while (pos < len) {
        int32_t cp;
        int k = u8_decode(data + pos, len - pos, &cp);
        if (k <= 0) return 1;
        if (i == 0) { *out = ax_str_from_bytes(data + pos, k); return 0; }
        pos += k;
        i--;
    }
    return 1;
}


int ax_str_codepoint_at(ax_str s, int64_t i, int32_t* out) {
    if (i < 0) return 1;
    int64_t pos = 0, len = ax_str_len(s);
    const uint8_t* data = ax_str_data(s);
    while (pos < len) {
        int32_t cp;
        int k = u8_decode(data + pos, len - pos, &cp);
        if (k <= 0) return 1;
        if (i == 0) { *out = cp; return 0; }
        pos += k;
        i--;
    }
    return 1;
}


int ax_str_from_codepoint(int32_t cp, ax_str* out) {
    uint8_t buf[4];
    int k = u8_encode(cp, buf);
    if (k == 0) return 1;
    *out = ax_str_from_bytes(buf, k);
    return 0;
}


int ax_str_contains(ax_str s, ax_str sub) {
    int64_t sl = ax_str_len(s), ssl = ax_str_len(sub);
    if (ssl == 0) return 1;
    if (ssl > sl) return 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* subp = AX_STR_RAW(sub);
    for (int64_t i = 0; i + ssl <= sl; i++) {
        if (memcmp(sp + i, subp, (size_t)ssl) == 0) return 1;
    }
    return 0;
}

int ax_str_contains_rune(ax_str s, int32_t cp) {
    int64_t i = 0, len = ax_str_len(s);
    const uint8_t* data = ax_str_data(s);
    while (i < len) {
        int32_t ccp;
        int k = u8_decode(data + i, len - i, &ccp);
        if (k <= 0) k = 1;
        if (ccp == cp) return 1;
        i += k;
    }
    return 0;
}

static int ax_str_char_in_set(int32_t cp, ax_str chars) {
    int64_t i = 0, len = ax_str_len(chars);
    const uint8_t* data = ax_str_data(chars);
    while (i < len) {
        int32_t ccp;
        int k = u8_decode(data + i, len - i, &ccp);
        if (k <= 0) k = 1;
        if (ccp == cp) return 1;
        i += k;
    }
    return 0;
}

int ax_str_contains_any(ax_str s, ax_str chars) {
    if (ax_str_len(chars) == 0) return 0;
    int64_t i = 0, len = ax_str_len(s);
    const uint8_t* data = ax_str_data(s);
    while (i < len) {
        int32_t cp;
        int k = u8_decode(data + i, len - i, &cp);
        if (k <= 0) k = 1;
        if (ax_str_char_in_set(cp, chars)) return 1;
        i += k;
    }
    return 0;
}

int64_t ax_str_index_any(ax_str s, ax_str chars) {
    if (ax_str_len(chars) == 0) return -1;
    int64_t i = 0, len = ax_str_len(s);
    int64_t cp_idx = 0;
    const uint8_t* data = ax_str_data(s);
    while (i < len) {
        int32_t cp;
        int k = u8_decode(data + i, len - i, &cp);
        if (k <= 0) k = 1;
        if (ax_str_char_in_set(cp, chars)) return cp_idx;
        i += k;
        cp_idx++;
    }
    return -1;
}

int64_t ax_str_last_index_any(ax_str s, ax_str chars) {
    if (ax_str_len(chars) == 0) return -1;
    int64_t i = 0, len = ax_str_len(s);
    int64_t cp_idx = 0;
    int64_t last = -1;
    const uint8_t* data = ax_str_data(s);
    while (i < len) {
        int32_t cp;
        int k = u8_decode(data + i, len - i, &cp);
        if (k <= 0) k = 1;
        if (ax_str_char_in_set(cp, chars)) last = cp_idx;
        i += k;
        cp_idx++;
    }
    return last;
}

int64_t ax_str_count(ax_str s, ax_str substr) {
    int64_t sl = ax_str_len(s), ssl = ax_str_len(substr);
    if (ssl == 0) return ax_str_len_cp(s) + 1;
    if (ssl > sl) return 0;
    int64_t count = 0;
    int64_t i = 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* subp = AX_STR_RAW(substr);
    while (i + ssl <= sl) {
        if (memcmp(sp + i, subp, (size_t)ssl) == 0) {
            count++;
            i += ssl;
        } else {
            i++;
        }
    }
    return count;
}

/* ---------------- 子串查找（按 UTF-8 码点索引，未找到返回 -1） ---------------- */

/* 返回 sub 在 s 中首次出现的码点索引；空子串匹配索引 0。 */
int64_t ax_str_index_of(ax_str s, ax_str sub) {
    int64_t sl = ax_str_len(s), ssl = ax_str_len(sub);
    if (ssl == 0) return 0;
    if (ssl > sl) return -1;
    int64_t cp_idx = 0;
    int64_t i = 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* subp = AX_STR_RAW(sub);
    while (i + ssl <= sl) {
        if (memcmp(sp + i, subp, (size_t)ssl) == 0) return cp_idx;
        int32_t cp;
        int k = u8_decode(sp + i, sl - i, &cp);
        if (k <= 0) k = 1;
        i += k;
        cp_idx++;
    }
    return -1;
}

/* 返回 sub 在 s 中最后出现的码点索引；空子串匹配尾部索引。 */
int64_t ax_str_last_index_of(ax_str s, ax_str sub) {
    int64_t sl = ax_str_len(s), ssl = ax_str_len(sub);
    if (ssl == 0) return ax_str_len_cp(s);
    if (ssl > sl) return -1;
    int64_t cp_idx = 0;
    int64_t i = 0;
    int64_t last = -1;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* subp = AX_STR_RAW(sub);
    while (i + ssl <= sl) {
        if (memcmp(sp + i, subp, (size_t)ssl) == 0) last = cp_idx;
        int32_t cp;
        int k = u8_decode(sp + i, sl - i, &cp);
        if (k <= 0) k = 1;
        i += k;
        cp_idx++;
    }
    return last;
}

ax_str* ax_str_split(ax_str s, ax_str sep, int64_t* n) {
    int64_t sl = ax_str_len(s), sepl = ax_str_len(sep);
    int64_t cap = 8, cnt = 0;
    ax_str* out = (ax_str*)ax_alloc((int64_t)sizeof(ax_str) * cap);
    if (sepl == 0) {
        out[0] = s; *n = 1; return out;
    }
    int64_t start = 0;
    int64_t i = 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* sepd = AX_STR_RAW(sep);
    while (i + sepl <= sl) {
        if (memcmp(sp + i, sepd, (size_t)sepl) == 0) {
            if (cnt + 1 >= cap) {
                cap *= 2;
                ax_str* nout = (ax_str*)ax_alloc((int64_t)sizeof(ax_str) * cap);
                memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
                ax_free(out);
                out = nout;
            }
            out[cnt++] = ax_str_from_bytes(sp + start, i - start);
            i += sepl;
            start = i;
        } else {
            i++;
        }
    }
    if (cnt + 1 > cap) {
        cap = cnt + 1;
        ax_str* nout = (ax_str*)ax_alloc((int64_t)sizeof(ax_str) * cap);
        memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
        ax_free(out);
        out = nout;
    }
    out[cnt++] = ax_str_from_bytes(sp + start, sl - start);
    *n = cnt;
    return out;
}

/* string.SplitN：按 sep 分割，最多分 n 份，达到 n 后停止，剩余部分作为最后一份 */
ax_str* ax_str_split_n(ax_str s, ax_str sep, int64_t n, int64_t* out_n) {
    int64_t sl = ax_str_len(s), sepl = ax_str_len(sep);
    int64_t cap = 8, cnt = 0;
    ax_str* out = (ax_str*)ax_alloc((int64_t)sizeof(ax_str) * cap);
    if (n <= 0) { *out_n = 0; return out; }
    if (sepl == 0) {
        out[0] = s; *out_n = 1; return out;
    }
    int64_t start = 0;
    int64_t i = 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* sepd = AX_STR_RAW(sep);
    while (cnt + 1 < n && i + sepl <= sl) {
        if (memcmp(sp + i, sepd, (size_t)sepl) == 0) {
            if (cnt + 1 >= cap) {
                cap *= 2;
                ax_str* nout = (ax_str*)ax_alloc((int64_t)sizeof(ax_str) * cap);
                memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
                ax_free(out);
                out = nout;
            }
            out[cnt++] = ax_str_from_bytes(sp + start, i - start);
            i += sepl;
            start = i;
        } else {
            i++;
        }
    }
    out[cnt++] = ax_str_from_bytes(sp + start, sl - start);
    *out_n = cnt;
    return out;
}

/* string.SplitAfter：按 sep 分割，并将 sep 保留在每一部分的末尾 */
ax_str* ax_str_split_after(ax_str s, ax_str sep, int64_t* n) {
    int64_t sl = ax_str_len(s), sepl = ax_str_len(sep);
    int64_t cap = 8, cnt = 0;
    ax_str* out = (ax_str*)ax_alloc((int64_t)sizeof(ax_str) * cap);
    if (sepl == 0) {
        out[0] = s; *n = 1; return out;
    }
    int64_t start = 0;
    int64_t i = 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* sepd = AX_STR_RAW(sep);
    while (i + sepl <= sl) {
        if (memcmp(sp + i, sepd, (size_t)sepl) == 0) {
            if (cnt + 1 >= cap) {
                cap *= 2;
                ax_str* nout = (ax_str*)ax_alloc((int64_t)sizeof(ax_str) * cap);
                memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
                ax_free(out);
                out = nout;
            }
            out[cnt++] = ax_str_from_bytes(sp + start, i + sepl - start);
            i += sepl;
            start = i;
        } else {
            i++;
        }
    }
    if (start < sl) {
        if (cnt + 1 > cap) {
            cap = cnt + 1;
            ax_str* nout = (ax_str*)ax_alloc((int64_t)sizeof(ax_str) * cap);
            memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
            ax_free(out);
            out = nout;
        }
        out[cnt++] = ax_str_from_bytes(sp + start, sl - start);
    }
    *n = cnt;
    return out;
}

/* string.Split arena 版本：结果数组在 arena 内 bump 分配，不触碰 malloc/free。 */
ax_str* ax_str_split_arena(ax_arena* ar, ax_str s, ax_str sep, int64_t* n) {
    int64_t sl = ax_str_len(s), sepl = ax_str_len(sep);
    int64_t cap = 8, cnt = 0;
    ax_str* out = (ax_str*)ax_arena_alloc(ar, (int64_t)sizeof(ax_str) * cap);
    if (sepl == 0) {
        out[0] = s; *n = 1; return out;
    }
    int64_t start = 0;
    int64_t i = 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* sepd = AX_STR_RAW(sep);
    while (i + sepl <= sl) {
        if (memcmp(sp + i, sepd, (size_t)sepl) == 0) {
            if (cnt + 1 >= cap) {
                cap *= 2;
                ax_str* nout = (ax_str*)ax_arena_alloc(ar, (int64_t)sizeof(ax_str) * cap);
                memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
                /* 不 ax_free(out)：arena 内的旧块由 arena_free 统一回收 */
                out = nout;
            }
            out[cnt++] = ax_str_from_bytes(sp + start, i - start);
            i += sepl;
            start = i;
        } else {
            i++;
        }
    }
    if (cnt + 1 > cap) {
        cap = cnt + 1;
        ax_str* nout = (ax_str*)ax_arena_alloc(ar, (int64_t)sizeof(ax_str) * cap);
        memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
        /* 不 ax_free(out)：arena 内的旧块由 arena_free 统一回收 */
        out = nout;
    }
    out[cnt++] = ax_str_from_bytes(sp + start, sl - start);
    *n = cnt;
    return out;
}

/* string.SplitN arena 版本。 */
ax_str* ax_str_split_n_arena(ax_arena* ar, ax_str s, ax_str sep, int64_t n, int64_t* out_n) {
    int64_t sl = ax_str_len(s), sepl = ax_str_len(sep);
    int64_t cap = 8, cnt = 0;
    ax_str* out = (ax_str*)ax_arena_alloc(ar, (int64_t)sizeof(ax_str) * cap);
    if (n <= 0) { *out_n = 0; return out; }
    if (sepl == 0) {
        out[0] = s; *out_n = 1; return out;
    }
    int64_t start = 0;
    int64_t i = 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* sepd = AX_STR_RAW(sep);
    while (cnt + 1 < n && i + sepl <= sl) {
        if (memcmp(sp + i, sepd, (size_t)sepl) == 0) {
            if (cnt + 1 >= cap) {
                cap *= 2;
                ax_str* nout = (ax_str*)ax_arena_alloc(ar, (int64_t)sizeof(ax_str) * cap);
                memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
                /* 不 ax_free(out)：arena 内的旧块由 arena_free 统一回收 */
                out = nout;
            }
            out[cnt++] = ax_str_from_bytes(sp + start, i - start);
            i += sepl;
            start = i;
        } else {
            i++;
        }
    }
    out[cnt++] = ax_str_from_bytes(sp + start, sl - start);
    *out_n = cnt;
    return out;
}

/* string.SplitAfter arena 版本。 */
ax_str* ax_str_split_after_arena(ax_arena* ar, ax_str s, ax_str sep, int64_t* n) {
    int64_t sl = ax_str_len(s), sepl = ax_str_len(sep);
    int64_t cap = 8, cnt = 0;
    ax_str* out = (ax_str*)ax_arena_alloc(ar, (int64_t)sizeof(ax_str) * cap);
    if (sepl == 0) {
        out[0] = s; *n = 1; return out;
    }
    int64_t start = 0;
    int64_t i = 0;
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* sepd = AX_STR_RAW(sep);
    while (i + sepl <= sl) {
        if (memcmp(sp + i, sepd, (size_t)sepl) == 0) {
            if (cnt + 1 >= cap) {
                cap *= 2;
                ax_str* nout = (ax_str*)ax_arena_alloc(ar, (int64_t)sizeof(ax_str) * cap);
                memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
                /* 不 ax_free(out)：arena 内的旧块由 arena_free 统一回收 */
                out = nout;
            }
            out[cnt++] = ax_str_from_bytes(sp + start, i + sepl - start);
            i += sepl;
            start = i;
        } else {
            i++;
        }
    }
    if (start < sl) {
        if (cnt + 1 > cap) {
            cap = cnt + 1;
            ax_str* nout = (ax_str*)ax_arena_alloc(ar, (int64_t)sizeof(ax_str) * cap);
            memcpy(nout, out, (size_t)cnt * sizeof(ax_str));
            /* 不 ax_free(out)：arena 内的旧块由 arena_free 统一回收 */
            out = nout;
        }
        out[cnt++] = ax_str_from_bytes(sp + start, sl - start);
    }
    *n = cnt;
    return out;
}


ax_str ax_str_trim(ax_str s) {
    int64_t sl = ax_str_len(s), a = 0, b = sl;
    const uint8_t* sp = ax_str_data(s);
    while (a < b && (sp[a] == ' ' || sp[a] == '\t' || sp[a] == '\n' || sp[a] == '\r')) a++;
    while (b > a && (sp[b-1] == ' ' || sp[b-1] == '\t' || sp[b-1] == '\n' || sp[b-1] == '\r')) b--;
    return ax_str_from_bytes(sp + a, b - a);
}

/* string.TrimLeft：去除左侧 cutset 中任意字符，按 UTF-8 码点返回剩余部分 */

/* string.TrimLeft：去除左侧 cutset 中任意字符，按 UTF-8 码点返回剩余部分 */
ax_str ax_str_trim_left(ax_str s, ax_str cutset) {
    int64_t sl = ax_str_len(s), a = 0;
    const uint8_t* sp = ax_str_data(s);
    while (a < sl) {
        int32_t cp;
        int k = u8_decode(sp + a, sl - a, &cp);
        if (k <= 0) k = 1;
        if (!ax_str_char_in_set(cp, cutset)) break;
        a += k;
    }
    return ax_str_from_bytes(sp + a, sl - a);
}

/* string.TrimRight：去除右侧 cutset 中任意字符，按 UTF-8 码点返回剩余部分 */

/* string.TrimRight：去除右侧 cutset 中任意字符，按 UTF-8 码点返回剩余部分 */
ax_str ax_str_trim_right(ax_str s, ax_str cutset) {
    int64_t sl = ax_str_len(s), b = sl;
    const uint8_t* sp = ax_str_data(s);
    while (b > 0) {
        int64_t i = b - 1;
        while (i > 0 && (sp[i] & 0xC0) == 0x80) i--;
        int32_t cp;
        int k = u8_decode(sp + i, b - i, &cp);
        if (k <= 0) k = 1;
        if (!ax_str_char_in_set(cp, cutset)) break;
        b = i;
    }
    return ax_str_from_bytes(sp, b);
}

/* string.TrimPrefix：去除前缀 prefix（按字节匹配），不匹配返回原串副本 */

/* string.TrimPrefix：去除前缀 prefix（按字节匹配），不匹配返回原串副本 */
ax_str ax_str_trim_prefix(ax_str s, ax_str prefix) {
    int64_t sl = ax_str_len(s), pl = ax_str_len(prefix);
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* pp = AX_STR_RAW(prefix);
    if (pl == 0) return ax_str_from_bytes(sp, sl);
    if (pl > sl) return ax_str_from_bytes(sp, sl);
    if (memcmp(sp, pp, (size_t)pl) != 0) return ax_str_from_bytes(sp, sl);
    return ax_str_from_bytes(sp + pl, sl - pl);
}

/* string.TrimSuffix：去除后缀 suffix（按字节匹配），不匹配返回原串副本 */

/* string.TrimSuffix：去除后缀 suffix（按字节匹配），不匹配返回原串副本 */
ax_str ax_str_trim_suffix(ax_str s, ax_str suffix) {
    int64_t sl = ax_str_len(s), spl = ax_str_len(suffix);
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* spp = AX_STR_RAW(suffix);
    if (spl == 0) return ax_str_from_bytes(sp, sl);
    if (spl > sl) return ax_str_from_bytes(sp, sl);
    if (memcmp(sp + sl - spl, spp, (size_t)spl) != 0)
        return ax_str_from_bytes(sp, sl);
    return ax_str_from_bytes(sp, sl - spl);
}


static int ax_is_space(uint8_t c) {
    return c == (uint8_t)' ' || c == (uint8_t)'\t' || c == (uint8_t)'\n' ||
           c == (uint8_t)'\r' || c == (uint8_t)'\v' || c == (uint8_t)'\f';
}

/* 字符串分割（对标 Go strings.Fields，按空白符分割，返回 ax_arr，元素为 ax_str） */

/* 字符串分割（对标 Go strings.Fields，按空白符分割，返回 ax_arr，元素为 ax_str） */
ax_arr ax_str_fields(ax_str s) {
    ax_arr arr;
    ax_arr_init(&arr);
    int64_t sl = ax_str_len(s), i = 0;
    const uint8_t* sp = ax_str_data(s);
    while (i < sl) {
        /* 跳过空白符 */
        while (i < sl && ax_is_space(sp[i])) i++;
        if (i >= sl) break;
        int64_t start = i;
        while (i < sl && !ax_is_space(sp[i])) i++;
        ax_str field = ax_str_from_bytes(sp + start, i - start);
        ax_arr_push(&arr, &field, (int64_t)sizeof(ax_str));
    }
    return arr;
}

/* ---------------- 大小写转换（仅 ASCII，UTF-8 多字节原样保留） ---------------- */


/* ---------------- 大小写转换（仅 ASCII，UTF-8 多字节原样保留） ---------------- */

static int u8_is_ascii_lower(uint8_t c) { return c >= 'a' && c <= 'z'; }
static int u8_is_ascii_upper(uint8_t c) { return c >= 'A' && c <= 'Z'; }
static uint8_t u8_to_ascii_upper(uint8_t c) { return u8_is_ascii_lower(c) ? (uint8_t)(c - 'a' + 'A') : c; }
static uint8_t u8_to_ascii_lower(uint8_t c) { return u8_is_ascii_upper(c) ? (uint8_t)(c - 'A' + 'a') : c; }


ax_str ax_str_to_upper(ax_str s) {
    int64_t sl = ax_str_len(s);
    uint8_t* buf = (uint8_t*)ax_alloc(sl <= 0 ? 1 : sl);
    const uint8_t* sp = ax_str_data(s);
    for (int64_t i = 0; i < sl; i++) buf[i] = u8_to_ascii_upper(sp[i]);
    ax_str r = ax_str_from_bytes(buf, sl);
    ax_free(buf);
    return r;
}


ax_str ax_str_to_lower(ax_str s) {
    int64_t sl = ax_str_len(s);
    uint8_t* buf = (uint8_t*)ax_alloc(sl <= 0 ? 1 : sl);
    const uint8_t* sp = ax_str_data(s);
    for (int64_t i = 0; i < sl; i++) buf[i] = u8_to_ascii_lower(sp[i]);
    ax_str r = ax_str_from_bytes(buf, sl);
    ax_free(buf);
    return r;
}

/* string.ToUpperRune / ToLowerRune：已在 axrt.h 中作为 static inline 定义，
 * 此处不再重复定义（避免跨 TU 重定义冲突）。*/


/* string.Title：每个单词首字母大写（对标 Go strings.Title，仅处理 ASCII。
 * 单词由空白符分隔；非 ASCII 字符不作大小写变换。 */

/* string.Title：每个单词首字母大写（对标 Go strings.Title，仅处理 ASCII。
 * 单词由空白符分隔；非 ASCII 字符不作大小写变换。 */
ax_str ax_str_title(ax_str s) {
    int64_t sl = ax_str_len(s);
    uint8_t* buf = (uint8_t*)ax_alloc(sl <= 0 ? 1 : sl);
    const uint8_t* sp = ax_str_data(s);
    int64_t pos = 0;
    int new_word = 1;
    for (int64_t i = 0; i < sl; i++) {
        uint8_t c = sp[i];
        if (ax_is_space(c)) {
            buf[pos++] = c;
            new_word = 1;
        } else if (new_word && u8_is_ascii_lower(c)) {
            buf[pos++] = (uint8_t)(c - 'a' + 'A');
            new_word = 0;
        } else {
            buf[pos++] = c;
            new_word = 0;
        }
    }
    ax_str r = ax_str_from_bytes(buf, pos);
    ax_free(buf);
    return r;
}

/* string.Map：对每个字符调用 mapping(int) -> int，结果拼接成新字符串。
 * mapping 返回 0 表示删除该字符；按 UTF-8 码点处理。（axlang int 映射为 int64_t） */

/* string.Map：对每个字符调用 mapping(int) -> int，结果拼接成新字符串。
 * mapping 返回 0 表示删除该字符；按 UTF-8 码点处理。（axlang int 映射为 int64_t） */
ax_str ax_str_map(ax_str s, int64_t (*mapping)(int64_t)) {
    int64_t sl = ax_str_len(s);
    uint8_t* buf = (uint8_t*)ax_alloc(sl <= 0 ? 1 : sl * 4);
    const uint8_t* sp = ax_str_data(s);
    int64_t pos = 0;
    int64_t i = 0;
    while (i < sl) {
        int32_t cp;
        int k = u8_decode(sp + i, sl - i, &cp);
        if (k <= 0) { buf[pos++] = sp[i]; i++; continue; }
        int r = mapping(cp);
        if (r > 0) {
            int kk = u8_encode((int32_t)r, buf + pos);
            if (kk > 0) pos += kk;
        }
        i += k;
    }
    ax_str r = ax_str_from_bytes(buf, pos);
    ax_free(buf);
    return r;
}

/* string.EqualFold：忽略大小写的字符串相等比较，对标 Go strings.EqualFold。
 * 仅处理 ASCII 大小写（A-Z<->a-z），非 ASCII 字符按字节比较；相等返回 1，否则返回 0。
 * 空字符串相等返回 1。标准 C11 实现。 */

/* string.EqualFold：忽略大小写的字符串相等比较，对标 Go strings.EqualFold。
 * 仅处理 ASCII 大小写（A-Z<->a-z），非 ASCII 字符按字节比较；相等返回 1，否则返回 0。
 * 空字符串相等返回 1。标准 C11 实现。 */



/* ---------------- 前缀/后缀判断 ---------------- */


/* ---------------- 前缀/后缀判断 ---------------- */








/* ---------------- 字符属性判断（对标 C <ctype.h>） ----------------
 * 作用于整个字符串：所有字符均满足返回 1，否则返回 0；空字符串返回 0。
 * 仅处理 ASCII 字符，UTF-8 多字节字符均视为不匹配。 */


/* ---------------- 字符属性判断（对标 C <ctype.h>） ----------------
 * 作用于整个字符串：所有字符均满足返回 1，否则返回 0；空字符串返回 0。
 * 仅处理 ASCII 字符，UTF-8 多字节字符均视为不匹配。 */

static int ax_u8_is_digit(uint8_t c) { return c >= (uint8_t)'0' && c <= (uint8_t)'9'; }
static int ax_u8_is_alpha(uint8_t c) {
    return (c >= (uint8_t)'a' && c <= (uint8_t)'z') || (c >= (uint8_t)'A' && c <= (uint8_t)'Z');
}
static int ax_u8_is_space(uint8_t c) {
    return c == (uint8_t)' ' || c == (uint8_t)'\t' || c == (uint8_t)'\n' ||
           c == (uint8_t)'\r' || c == (uint8_t)'\v' || c == (uint8_t)'\f';
}
static int ax_u8_is_lower(uint8_t c) { return c >= (uint8_t)'a' && c <= (uint8_t)'z'; }
static int ax_u8_is_upper(uint8_t c) { return c >= (uint8_t)'A' && c <= (uint8_t)'Z'; }
static int ax_u8_is_alnum(uint8_t c) { return ax_u8_is_digit(c) || ax_u8_is_alpha(c); }


int ax_str_is_digit(ax_str s) {
    if (ax_str_len(s) == 0) return 0;
    const uint8_t* sp = ax_str_data(s);
    int64_t sl = ax_str_len(s);
    for (int64_t i = 0; i < sl; i++) {
        if (!ax_u8_is_digit(sp[i])) return 0;
    }
    return 1;
}


int ax_str_is_alpha(ax_str s) {
    if (ax_str_len(s) == 0) return 0;
    const uint8_t* sp = ax_str_data(s);
    int64_t sl = ax_str_len(s);
    for (int64_t i = 0; i < sl; i++) {
        if (!ax_u8_is_alpha(sp[i])) return 0;
    }
    return 1;
}


int ax_str_is_space(ax_str s) {
    if (ax_str_len(s) == 0) return 0;
    const uint8_t* sp = ax_str_data(s);
    int64_t sl = ax_str_len(s);
    for (int64_t i = 0; i < sl; i++) {
        if (!ax_u8_is_space(sp[i])) return 0;
    }
    return 1;
}


int ax_str_is_lower(ax_str s) {
    if (ax_str_len(s) == 0) return 0;
    const uint8_t* sp = ax_str_data(s);
    int64_t sl = ax_str_len(s);
    for (int64_t i = 0; i < sl; i++) {
        if (!ax_u8_is_lower(sp[i])) return 0;
    }
    return 1;
}


int ax_str_is_upper(ax_str s) {
    if (ax_str_len(s) == 0) return 0;
    const uint8_t* sp = ax_str_data(s);
    int64_t sl = ax_str_len(s);
    for (int64_t i = 0; i < sl; i++) {
        if (!ax_u8_is_upper(sp[i])) return 0;
    }
    return 1;
}


int ax_str_is_alnum(ax_str s) {
    if (ax_str_len(s) == 0) return 0;
    const uint8_t* sp = ax_str_data(s);
    int64_t sl = ax_str_len(s);
    for (int64_t i = 0; i < sl; i++) {
        if (!ax_u8_is_alnum(sp[i])) return 0;
    }
    return 1;
}

/* ---------------- 连接数组（sep 作为分隔符） ---------------- */


/* ---------------- 连接数组（sep 作为分隔符） ---------------- */

ax_str ax_str_join(ax_str sep, ax_str* parts, int64_t n) {
    if (n <= 0) return ax_str_empty();
    int64_t sepl = ax_str_len(sep);
    uint8_t sep_buf[AX_STR_SSO_MAX];
    const uint8_t* sepd = ax_str_data(sep);
    /* ax_str_data 对按值传入的 s 返回其栈内副本的 buf 地址；SSO 分隔符必须
     * 立即拷贝到稳定缓冲，避免循环内 ax_str_data(parts[i]) 复用同一栈槽。 */
    if (sepl > 0 && sepl <= AX_STR_SSO_MAX) {
        memcpy(sep_buf, sepd, (size_t)sepl);
        sepd = sep_buf;
    }
    int64_t total = 0;
    for (int64_t i = 0; i < n; i++) {
        total += ax_str_len(parts[i]);
        if (i + 1 < n) total += sepl;
    }
    uint8_t* buf = (uint8_t*)ax_alloc(total <= 0 ? 1 : total);
    int64_t pos = 0;
    for (int64_t i = 0; i < n; i++) {
        int64_t l = ax_str_len(parts[i]);
        if (l > 0) {
            memcpy(buf + pos, ax_str_data(parts[i]), (size_t)l);
            pos += l;
        }
        if (i + 1 < n && sepl > 0) {
            memcpy(buf + pos, sepd, (size_t)sepl);
            pos += sepl;
        }
    }
    ax_str r = ax_str_from_bytes(buf, pos);
    ax_free(buf);
    return r;
}

/* ---------------- arena 版本的字符串连接 ----------------
 * 结果缓冲区在 arena 内 bump 分配，不 ax_free（由 arena_free 一次性回收）。
 * 短结果（≤SSO_MAX）走内嵌，不触碰 arena。长结果走 arena 堆，不登记 owned 表，
 * 调用者不应对返回值调用 ax_str_free（arena 统一回收）。 */
ax_str ax_str_join_arena(ax_arena* ar, ax_str sep, ax_str* parts, int64_t n) {
    if (n <= 0) return ax_str_empty();
    int64_t sepl = ax_str_len(sep);
    uint8_t sep_buf[AX_STR_SSO_MAX];
    const uint8_t* sepd = ax_str_data(sep);
    if (sepl > 0 && sepl <= AX_STR_SSO_MAX) {
        memcpy(sep_buf, sepd, (size_t)sepl);
        sepd = sep_buf;
    }
    int64_t total = 0;
    for (int64_t i = 0; i < n; i++) {
        total += ax_str_len(parts[i]);
        if (i + 1 < n) total += sepl;
    }
    if (total <= AX_STR_SSO_MAX) {
        uint8_t buf[AX_STR_SSO_MAX];
        int64_t pos = 0;
        for (int64_t i = 0; i < n; i++) {
            int64_t l = ax_str_len(parts[i]);
            if (l > 0) {
                memcpy(buf + pos, ax_str_data(parts[i]), (size_t)l);
                pos += l;
            }
            if (i + 1 < n && sepl > 0) {
                memcpy(buf + pos, sepd, (size_t)sepl);
                pos += sepl;
            }
        }
        return ax_str_make_inline(buf, total);
    }
    uint8_t* buf = (uint8_t*)ax_arena_alloc(ar, total <= 0 ? 1 : total);
    int64_t pos = 0;
    for (int64_t i = 0; i < n; i++) {
        int64_t l = ax_str_len(parts[i]);
        if (l > 0) {
            memcpy(buf + pos, ax_str_data(parts[i]), (size_t)l);
            pos += l;
        }
        if (i + 1 < n && sepl > 0) {
            memcpy(buf + pos, sepd, (size_t)sepl);
            pos += sepl;
        }
    }
    /* 不 ax_free(buf)：arena 内由 arena_free 统一回收 */
    return ax_str_make_heap(buf, pos);
}

/* ---------------- 替换所有出现 ---------------- */


/* ---------------- 替换所有出现 ---------------- */

ax_str ax_str_replace(ax_str s, ax_str old, ax_str new) {
    int64_t sl = ax_str_len(s), ol = ax_str_len(old), nl = ax_str_len(new);
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* oldp = AX_STR_RAW(old);
    const uint8_t* newp = AX_STR_RAW(new);
    if (ol == 0) return ax_str_from_bytes(sp, sl); /* 空模式不替换 */
    /* 第一遍：计算结果长度 */
    int64_t count = 0, pos = 0;
    while (pos + ol <= sl) {
        if (memcmp(sp + pos, oldp, (size_t)ol) == 0) {
            count++;
            pos += ol;
        } else {
            pos++;
        }
    }
    int64_t total = sl + count * (nl - ol);
    if (total < 0) total = 0;
    uint8_t* buf = (uint8_t*)ax_alloc(total <= 0 ? 1 : total);
    int64_t out = 0;
    pos = 0;
    while (pos + ol <= sl) {
        if (memcmp(sp + pos, oldp, (size_t)ol) == 0) {
            if (nl > 0) {
                memcpy(buf + out, newp, (size_t)nl);
                out += nl;
            }
            pos += ol;
        } else {
            buf[out++] = sp[pos++];
        }
    }
    /* 拷贝剩余尾部 */
    while (pos < sl) {
        buf[out++] = sp[pos++];
    }
    ax_str r = ax_str_from_bytes(buf, out);
    ax_free(buf);
    return r;
}

/* ---------------- arena 版本的字符串替换 ----------------
 * 结果缓冲区在 arena 内 bump 分配，不 ax_free（由 arena_free 一次性回收）。
 * 短结果（≤SSO_MAX）走内嵌，不触碰 arena。长结果走 arena 堆，不登记 owned 表，
 * 调用者不应对返回值调用 ax_str_free（arena 统一回收）。 */
ax_str ax_str_replace_arena(ax_arena* ar, ax_str s, ax_str old, ax_str new) {
    int64_t sl = ax_str_len(s), ol = ax_str_len(old), nl = ax_str_len(new);
    const uint8_t* sp = AX_STR_RAW(s);
    const uint8_t* oldp = AX_STR_RAW(old);
    const uint8_t* newp = AX_STR_RAW(new);
    if (ol == 0) return s; /* 空模式不替换，直接返回原视图 */
    /* 第一遍：计算结果长度 */
    int64_t count = 0, pos = 0;
    while (pos + ol <= sl) {
        if (memcmp(sp + pos, oldp, (size_t)ol) == 0) {
            count++;
            pos += ol;
        } else {
            pos++;
        }
    }
    int64_t total = sl + count * (nl - ol);
    if (total < 0) total = 0;
    if (total <= AX_STR_SSO_MAX) {
        uint8_t buf[AX_STR_SSO_MAX];
        int64_t out = 0;
        pos = 0;
        while (pos + ol <= sl) {
            if (memcmp(sp + pos, oldp, (size_t)ol) == 0) {
                if (nl > 0) {
                    memcpy(buf + out, newp, (size_t)nl);
                    out += nl;
                }
                pos += ol;
            } else {
                buf[out++] = sp[pos++];
            }
        }
        while (pos < sl) buf[out++] = sp[pos++];
        return ax_str_make_inline(buf, total);
    }
    uint8_t* buf = (uint8_t*)ax_arena_alloc(ar, total <= 0 ? 1 : total);
    int64_t out = 0;
    pos = 0;
    while (pos + ol <= sl) {
        if (memcmp(sp + pos, oldp, (size_t)ol) == 0) {
            if (nl > 0) {
                memcpy(buf + out, newp, (size_t)nl);
                out += nl;
            }
            pos += ol;
        } else {
            buf[out++] = sp[pos++];
        }
    }
    while (pos < sl) buf[out++] = sp[pos++];
    /* 不 ax_free(buf)：arena 内由 arena_free 统一回收 */
    return ax_str_make_heap(buf, out);
}

/* ---------------- 重复 n 次 ---------------- */


/* ---------------- 重复 n 次 ---------------- */

ax_str ax_str_repeat(ax_str s, int64_t n) {
    int64_t sl = ax_str_len(s);
    const uint8_t* sp = ax_str_data(s);
    if (n <= 0 || sl == 0) return ax_str_empty();
    int64_t total = sl * n;
    uint8_t* buf = (uint8_t*)ax_alloc(total <= 0 ? 1 : total);
    for (int64_t i = 0; i < n; i++) {
        memcpy(buf + i * sl, sp, (size_t)sl);
    }
    ax_str r = ax_str_from_bytes(buf, total);
    ax_free(buf);
    return r;
}

/* ---------------- arena 版本的字符串重复 ----------------
 * 结果缓冲区在 arena 内 bump 分配，不 ax_free（由 arena_free 一次性回收）。
 * 短结果（≤SSO_MAX）走内嵌，不触碰 arena。长结果走 arena 堆，不登记 owned 表，
 * 调用者不应对返回值调用 ax_str_free（arena 统一回收）。 */
ax_str ax_str_repeat_arena(ax_arena* ar, ax_str s, int64_t n) {
    int64_t sl = ax_str_len(s);
    const uint8_t* sp = ax_str_data(s);
    if (n <= 0 || sl == 0) return ax_str_empty();
    int64_t total = sl * n;
    if (total <= AX_STR_SSO_MAX) {
        uint8_t buf[AX_STR_SSO_MAX];
        for (int64_t i = 0; i < n; i++) memcpy(buf + i * sl, sp, (size_t)sl);
        return ax_str_make_inline(buf, total);
    }
    uint8_t* buf = (uint8_t*)ax_arena_alloc(ar, total <= 0 ? 1 : total);
    for (int64_t i = 0; i < n; i++) memcpy(buf + i * sl, sp, (size_t)sl);
    /* 不 ax_free(buf)：arena 内由 arena_free 统一回收 */
    return ax_str_make_heap(buf, total);
}


ax_str ax_str_slice_cp(ax_str s, int64_t from, int64_t to) {
    int64_t sl = ax_str_len(s);
    const uint8_t* sp = ax_str_data(s);
    if (from < 0) from = 0;
    int64_t pos = 0, c0 = -1, c1 = -1, idx = 0;
    while (pos <= sl) {
        if (idx == from) c0 = pos;
        if (idx == to) { c1 = pos; break; }
        if (pos == sl) break;
        int32_t cp;
        int k = u8_decode(sp + pos, sl - pos, &cp);
        if (k <= 0) break;
        pos += k;
        idx++;
    }
    if (c0 < 0) c0 = sl;
    if (c1 < 0) c1 = sl;
    if (c1 < c0) c1 = c0;
    return ax_str_from_bytes(sp + c0, c1 - c0);
}


ax_str ax_str_of_int(int64_t v) {
    char buf[32];
    int n = snprintf(buf, sizeof buf, "%" PRId64, v);
    return ax_str_from_bytes((const uint8_t*)buf, n);
}


ax_str ax_str_of_uint(uint64_t v) {
    char buf[32];
    int n = snprintf(buf, sizeof buf, "%" PRIu64, v);
    return ax_str_from_bytes((const uint8_t*)buf, n);
}





ax_str ax_str_of_f64(double v) {
    char buf[64];
    int n = snprintf(buf, sizeof buf, "%.15g", v);
    /* 保证是浮点形态：没有 '.' 也没有 'e' 时补 ".0" */
    int has = 0;
    for (int i = 0; i < n; i++) if (buf[i] == '.' || buf[i] == 'e' || buf[i] == 'E') has = 1;
    if (!has) { buf[n++] = '.'; buf[n++] = '0'; buf[n] = 0; }
    return ax_str_from_bytes((const uint8_t*)buf, n);
}


ax_str ax_str_of_dec(double v) { return ax_str_of_f64(v); }


/* ================================================================ builder */
void ax_sb_init(ax_sb* b) { b->buf = NULL; b->len = 0; b->cap = 0; }


static void sb_reserve(ax_sb* b, int64_t need) {
    if (b->len + need <= b->cap) return;
    int64_t cap = b->cap ? b->cap : 32;
    while (cap < b->len + need) cap *= 2;
    uint8_t* nb = (uint8_t*)ax_alloc(cap);
    if (b->buf) {
        memcpy(nb, b->buf, (size_t)b->len);
        ax_free(b->buf);
    }
    b->buf = nb;
    b->cap = cap;
}


void ax_sb_push(ax_sb* b, ax_str s) {
    int64_t sl = ax_str_len(s);
    if (sl <= 0) return;
    sb_reserve(b, sl);
    memcpy(b->buf + b->len, ax_str_data(s), (size_t)sl);
    b->len += sl;
}

void ax_sb_push_byte(ax_sb* b, uint8_t c) {
    sb_reserve(b, 1);
    b->buf[b->len++] = c;
}


/* 内部辅助：push 一个临时串后释放其缓冲。ax_str_empty() 为静态指针，len==0 不释放。
   内嵌（SSO）字符串的数据在栈上 s.buf 中，绝不能 ax_free；仅堆模式字符串才释放。 */
static void sb_push_owned(ax_sb* b, ax_str s) {
    ax_sb_push(b, s);
    if (ax_str_len(s) > 0 && ax_str_is_heap(s)) ax_free((void*)ax_str_data(s));
}

void ax_sb_push_cstr(ax_sb* b, const char* s) {
    /* s 是调用方的 C 字符串（字面量或栈缓冲区），不是本函数分配的内存。
       直接拷贝进 string builder，不分配、不登记、无需释放——避免
       ax_str_from_cstr 产生的临时堆缓冲永不释放的泄漏（json jstr_escape
       中每个 ax_sb_push_cstr 都会残留一小块）。 */
    if (!s) return;
    int64_t n = (int64_t)strlen(s);
    if (n <= 0) return;
    sb_reserve(b, n);
    memcpy(b->buf + b->len, s, (size_t)n);
    b->len += n;
}


void ax_sb_push_int(ax_sb* b, int64_t v) { sb_push_owned(b, ax_str_of_int(v)); }
void ax_sb_push_uint(ax_sb* b, uint64_t v) { sb_push_owned(b, ax_str_of_uint(v)); }
void ax_sb_push_f64(ax_sb* b, double v) { sb_push_owned(b, ax_str_of_f64(v)); }


void ax_sb_push_f64_n(ax_sb* b, double v, int32_t digits) {
    char fmt[16];
    snprintf(fmt, sizeof fmt, "%%.%df", (int)digits);
    char buf[256];
    int n = snprintf(buf, sizeof buf, fmt, v);
    sb_push_owned(b, ax_str_from_bytes((const uint8_t*)buf, n));
}


void ax_sb_push_dec(ax_sb* b, ax_dec v) { sb_push_owned(b, ax_dec_to_str(v)); }


void ax_sb_push_dec_n(ax_sb* b, ax_dec v, int32_t digits) {
    /* `:.N` 的语义是「固定 N 位小数」——先按 N 位四舍五入，再把尾零补回去。
       ax_dec_to_str 会去掉无意义的尾零（10.50 → "10.5"），不能直接用它收尾。 */
    ax_dec d = ax_dec_round(v, digits, ROUND_HALF_UP);
    ax_str s = ax_dec_to_str(d);
    int64_t sl = ax_str_len(s);
    int64_t dot = -1;
    for (int64_t i = 0; i < sl; i++) {
        if (ax_str_data(s)[i] == '.') { dot = i; break; }
    }
    int64_t frac = dot < 0 ? 0 : (sl - dot - 1);
    sb_push_owned(b, s);
    if (digits > 0 && frac < digits) {
        if (dot < 0) ax_sb_push_cstr(b, ".");
        for (int32_t i = (int32_t)frac; i < digits; i++) ax_sb_push_cstr(b, "0");
    }
}


ax_str ax_sb_finish(ax_sb* b) {
    ax_str s = ax_str_from_bytes(b->buf ? b->buf : (const uint8_t*)"", b->len);
    if (b->buf) ax_free(b->buf);
    b->buf = NULL;
    b->len = b->cap = 0;
    return s;
}

/* ================================================================ decimal */


ax_str ax_str_of_int_base(int64_t v, int base) {
    char buf[64];
    int n;
    if (base <= 0 || base == 10) {
        n = snprintf(buf, sizeof buf, "%lld", (long long)v);
    } else if (base == 16) {
        n = snprintf(buf, sizeof buf, "%llx", (unsigned long long)v);
    } else if (base == 8) {
        n = snprintf(buf, sizeof buf, "%llo", (unsigned long long)v);
    } else if (base == 2) {
        /* 标准 C 无 %b，手动二进制 */
        char tmp[65];
        int i = 64;
        tmp[i--] = 0;
        unsigned long long u = (unsigned long long)v;
        if (u == 0) {
            tmp[i--] = '0';
        } else {
            while (u > 0) {
                tmp[i--] = (char)('0' + (int)(u & 1ULL));
                u >>= 1;
            }
        }
        n = (int)(64 - i - 1);
        memcpy(buf, tmp + i + 1, (size_t)n);
        buf[n] = 0;
    } else {
        n = snprintf(buf, sizeof buf, "%lld", (long long)v);
    }
    return ax_str_from_bytes((const uint8_t*)buf, n);
}

/* strconv 无符号进制解析（对标 Go strconv.ParseUint，标准 C11 实现）：
 * axlang 无 uint 类型，故返回 int（int64）；失败或超出 int64 范围返回 0。
 * base 支持 2、8、10、16；base<=0 时按字符串前缀自动判断。 */
int64_t ax_parse_uint_base(ax_str s, int base) {
    char buf[64];
    int64_t sl = ax_str_len(s);
    if (sl <= 0 || sl >= 63) return 0;
    memcpy(buf, ax_str_data(s), (size_t)sl);
    buf[sl] = 0;
    char* end = NULL;
    int b = base;
    if (b <= 0) {
        if (sl >= 2 && buf[0] == '0' && (buf[1] == 'x' || buf[1] == 'X')) b = 16;
        else if (buf[0] == '0') b = 8;
        else b = 10;
    }
    errno = 0;
    unsigned long long u = strtoull(buf, &end, b);
    if (errno != 0 || !end || end == buf) return 0;
    while (*end == ' ' || *end == '\t') end++;
    if (*end != 0) return 0;
    if (u > (unsigned long long)INT64_MAX) return 0;  /* 超出 int64 范围 */
    return (int64_t)u;
}

/* strconv 无符号进制格式化（对标 Go strconv.FormatUint，标准 C11 实现）：
 * v 按无符号解释并格式化；base 支持 2、8、10、16；base<=0 时按 10 进制输出。 */

/* strconv 无符号进制格式化（对标 Go strconv.FormatUint，标准 C11 实现）：
 * v 按无符号解释并格式化；base 支持 2、8、10、16；base<=0 时按 10 进制输出。 */
ax_str ax_str_of_uint_base(int64_t v, int base) {
    char buf[64];
    int n;
    unsigned long long u = (unsigned long long)v;  /* 按无符号解释 */
    if (base <= 0 || base == 10) {
        n = snprintf(buf, sizeof buf, "%llu", u);
    } else if (base == 16) {
        n = snprintf(buf, sizeof buf, "%llx", u);
    } else if (base == 8) {
        n = snprintf(buf, sizeof buf, "%llo", u);
    } else if (base == 2) {
        /* 标准 C 无 %b，手动二进制 */
        char tmp[65];
        int i = 64;
        tmp[i--] = 0;
        if (u == 0) {
            tmp[i--] = '0';
        } else {
            while (u > 0) {
                tmp[i--] = (char)('0' + (int)(u & 1ULL));
                u >>= 1;
            }
        }
        n = (int)(64 - i - 1);
        memcpy(buf, tmp + i + 1, (size_t)n);
        buf[n] = 0;
    } else {
        n = snprintf(buf, sizeof buf, "%llu", u);
    }
    return ax_str_from_bytes((const uint8_t*)buf, n);
}

/* ---------------- strconv 字符串引用处理（对标 Go strconv.Quote/Unquote/CanBackquote） ----------------
 * 标准 C11 实现，无编译器扩展。 */

/* 检查字符是否为可打印字符（Go 的 IsPrint 语义：0x20~0x7E，以及 tab 0x09 在反引号中允许） */

/* ---------------- strconv 字符串引用处理（对标 Go strconv.Quote/Unquote/CanBackquote） ----------------
 * 标准 C11 实现，无编译器扩展。 */

/* 检查字符是否为可打印字符（Go 的 IsPrint 语义：0x20~0x7E，以及 tab 0x09 在反引号中允许） */
int ax_u8_is_printable(uint8_t c) {
    return c >= (uint8_t)0x20 && c <= (uint8_t)0x7e;
}


int ax_str_can_backquote(ax_str s) {
    /* 单行反引号字符串：不含换行符，不含除 tab 外的控制字符 */
    int64_t sl = ax_str_len(s);
    const uint8_t* sp = ax_str_data(s);
    for (int64_t i = 0; i < sl; i++) {
        uint8_t c = sp[i];
        if (c == (uint8_t)'\n' || c == (uint8_t)'\r') return 0;
        if (c != (uint8_t)'\t' && (c < (uint8_t)0x20 || c == (uint8_t)0x7f)) return 0;
    }
    return 1;
}

/* 将一个字节写入 Go 转义序列，返回写入的字符数（不含 NUL）。
 * buf 必须至少有 6 字节空间（\UXXXXXXXX 最长 10 字节，这里保守按 6 足够）。 */

ax_str ax_str_quote(ax_str s) {
    /* 最坏情况：每个字节都转义为 \xHH（4 字节），加首尾引号和 NUL */
    int64_t sl = ax_str_len(s);
    const uint8_t* sp = ax_str_data(s);
    int64_t cap = sl * 4 + 3;
    uint8_t* buf = (uint8_t*)ax_alloc(cap);
    int64_t pos = 0;
    buf[pos++] = '"';
    for (int64_t i = 0; i < sl; i++) {
        char esc[8];
        int n = ax_quote_escape(sp[i], esc);
        if (pos + n > cap - 2) break;  /* 保留空间给结尾引号和 NUL */
        memcpy(buf + pos, esc, (size_t)n);
        pos += n;
    }
    buf[pos++] = '"';
    buf[pos] = 0;
    ax_str r = ax_str_from_bytes(buf, pos);
    ax_free(buf);
    return r;
}

/* 十六进制字符转数值，失败返回 -1（前向声明，供 ax_unquote_escape 调用） */

ax_str ax_str_unquote(ax_str s) {
    /* 必须以双引号开始和结束，且长度至少 2 */
    int64_t sl = ax_str_len(s);
    const uint8_t* sp = ax_str_data(s);
    if (sl < 2 || sp[0] != (uint8_t)'"' || sp[sl - 1] != (uint8_t)'"')
        return ax_str_empty();

    const uint8_t* p = sp + 1;       /* 跳过首引号 */
    const uint8_t* end = sp + sl - 1;  /* 不含尾引号 */
    int64_t cap = sl;              /* 最多不超过原长度（去掉引号后） */
    uint8_t* buf = (uint8_t*)ax_alloc(cap <= 0 ? 1 : cap);
    int64_t pos = 0;

    while (p < end) {
        if (*p == (uint8_t)'\\') {
            p++;  /* 跳过反斜杠 */
            uint8_t ch;
            if (ax_unquote_escape(&p, end, &ch) < 0) {
                /* 转义序列非法，返回空串 */
                ax_free(buf);
                return ax_str_empty();
            }
            buf[pos++] = ch;
        } else {
            buf[pos++] = *p;
            p++;
        }
    }
    ax_str r = ax_str_from_bytes(buf, pos);
    ax_free(buf);
    return r;
}

/* ---------------- 文件（Rt-13） ---------------- */

/* ax_str → 以 NUL 结尾的栈缓冲；路径过长返回 0（与 ax_read_file 同一上限）。 */
