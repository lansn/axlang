/* axrt_syms.c -- 为 axrt.h 中 static inline 函数提供外部符号定义
 *
 * 本文件不包含 axrt.h（避免与头文件中 static inline 定义重复定义）。
 * 仅前向声明所需类型与被调用的运行时函数，再给出等价的外部定义，
 * 供跨编译单元、函数指针及 -O0 场景下无法内联时链接使用。
 *
 * 纯标准 C11，不使用任何 GNU/Clang 扩展。
 */

#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

/* ---------- 类型前向声明（与 axrt.h 保持一致） ---------- */
/* ax_str：24 字节 SSO，bit63=1 堆模式，bit63=0 内嵌模式 */
typedef struct {
    uint64_t tag;
    const uint8_t* heap;     /* 堆模式：指向 NUL 结尾缓冲区（bit63=0 时无效） */
    uint8_t buf[15];         /* 内嵌模式：直接存储字符（bit63=1 时无效） */
} ax_str;
/* ax_arr：数组视图 */
typedef struct { int64_t len, cap; void* data; } ax_arr;
typedef struct ax_arena ax_arena;

/* ---------- 被调用的运行时函数声明（定义在 axrt_core.c / axrt_str.c / axrt_filepath.c） ---------- */
void*  ax_alloc(int64_t size);
void   ax_free(void* p);
void*  ax_arena_alloc(ax_arena* ar, int64_t size);
ax_str ax_str_from_bytes(const uint8_t* p, int64_t n);
/* ---------- ax_str 的 out-of-line 外部定义 ---------- *
 * axrt.h 中 ax_str_len / ax_str_data / ax_str_make_lit 是 static inline，
 * 供包含 axrt.h 的翻译单元内联使用。axrt_syms.c 不包含 axrt.h（避免与
 * 头文件中 static inline 定义重复），故在此为三者提供等价的外部
 * 定义，供 axrt_syms.c 内部调用及跨 TU 链接时解析未能内联的引用
 *（-O0、取函数地址、LTO 禁用等场景）。与 axrt.h 实现严格保持一致。 */

int64_t ax_str_len(ax_str s) {
    if (s.tag & (1ULL << 63)) return (int64_t)(s.tag & ~(1ULL << 63));
    return (int64_t)(s.tag & 0x3F);
}

const uint8_t* ax_str_data(ax_str s) {
    if (s.tag & (1ULL << 63)) return s.heap;
    return (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
}

ax_str ax_str_make_lit(const uint8_t* p, int64_t n) {
    ax_str s;
    if (n <= 0) { s.tag = 0; return s; }
    if (n <= 15) {
        s.tag = (uint64_t)(n & 0x3F);
        if (n > 0) memcpy((uint8_t*)((char*)(&s) + offsetof(ax_str, buf)), p, (size_t)n);
        return s;
    }
    s.tag = (1ULL << 63) | (uint64_t)n;
    s.heap = p;
    return s;
}

/* ---------- 字符串 static inline 外部定义 ---------- */

ax_str ax_str_empty(void) {
    ax_str s; s.tag = 0; return s;
}

int64_t ax_str_byte_len(ax_str s) { return ax_str_len(s); }

int64_t ax_str_byte_at(ax_str s, int64_t i) {
    if (i < 0 || i >= ax_str_len(s)) return -1;
    if (s.tag & (1ULL << 63)) return (int64_t)s.heap[i];
    return (int64_t)((const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf)))[i];
}

int ax_str_eq(ax_str a, ax_str b) {
    int64_t la = ax_str_len(a), lb = ax_str_len(b);
    if (la != lb) return 0;
    if (la == 0) return 1;
    const uint8_t* da = (a.tag & (1ULL << 63)) ? a.heap
        : (const uint8_t*)((const char*)(&a) + offsetof(ax_str, buf));
    const uint8_t* db = (b.tag & (1ULL << 63)) ? b.heap
        : (const uint8_t*)((const char*)(&b) + offsetof(ax_str, buf));
    return memcmp(da, db, (size_t)la) == 0;
}

int ax_str_cmp(ax_str a, ax_str b) {
    int64_t la = ax_str_len(a), lb = ax_str_len(b);
    int64_t n = la < lb ? la : lb;
    const uint8_t* da = (a.tag & (1ULL << 63)) ? a.heap
        : (const uint8_t*)((const char*)(&a) + offsetof(ax_str, buf));
    const uint8_t* db = (b.tag & (1ULL << 63)) ? b.heap
        : (const uint8_t*)((const char*)(&b) + offsetof(ax_str, buf));
    int r = n ? memcmp(da, db, (size_t)n) : 0;
    if (r != 0) return r < 0 ? -1 : 1;
    if (la == lb) return 0;
    return la < lb ? -1 : 1;
}

int ax_str_equal_fold(ax_str a, ax_str b) {
    int64_t la = ax_str_len(a), lb = ax_str_len(b);
    if (la != lb) return 0;
    const uint8_t* da = (a.tag & (1ULL << 63)) ? a.heap
        : (const uint8_t*)((const char*)(&a) + offsetof(ax_str, buf));
    const uint8_t* db = (b.tag & (1ULL << 63)) ? b.heap
        : (const uint8_t*)((const char*)(&b) + offsetof(ax_str, buf));
    for (int64_t i = 0; i < la; i++) {
        uint8_t ca = da[i] >= 'A' && da[i] <= 'Z' ? (uint8_t)(da[i] - 'A' + 'a') : da[i];
        uint8_t cb = db[i] >= 'A' && db[i] <= 'Z' ? (uint8_t)(db[i] - 'A' + 'a') : db[i];
        if (ca != cb) return 0;
    }
    return 1;
}

int ax_str_starts_with(ax_str s, ax_str prefix) {
    int64_t ls = ax_str_len(s), lp = ax_str_len(prefix);
    if (lp == 0) return 1;
    if (lp > ls) return 0;
    const uint8_t* sp = (s.tag & (1ULL << 63)) ? s.heap
        : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
    const uint8_t* pp = (prefix.tag & (1ULL << 63)) ? prefix.heap
        : (const uint8_t*)((const char*)(&prefix) + offsetof(ax_str, buf));
    return memcmp(sp, pp, (size_t)lp) == 0 ? 1 : 0;
}

int ax_str_ends_with(ax_str s, ax_str suffix) {
    int64_t ls = ax_str_len(s), lsf = ax_str_len(suffix);
    if (lsf == 0) return 1;
    if (lsf > ls) return 0;
    const uint8_t* sp = (s.tag & (1ULL << 63)) ? s.heap
        : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
    const uint8_t* spp = (suffix.tag & (1ULL << 63)) ? suffix.heap
        : (const uint8_t*)((const char*)(&suffix) + offsetof(ax_str, buf));
    return memcmp(sp + ls - lsf, spp, (size_t)lsf) == 0 ? 1 : 0;
}

ax_str ax_str_of_bool(int v) {
    if (v) return ax_str_make_lit((const uint8_t*)"true", 4);
    else   return ax_str_make_lit((const uint8_t*)"false", 5);
}

/* ---------- 数组 static inline 外部定义 ---------- */

void ax_arr_push(ax_arr* a, const void* v, int64_t esz) {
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

int ax_arr_eq(const ax_arr* a, const ax_arr* b, int64_t esz) {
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

void ax_arr_push_arena(ax_arena* ar, ax_arr* a, const void* v, int64_t esz) {
    if (a->len >= a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        void* nd = ax_arena_alloc(ar, cap * esz);
        if (a->len > 0) memcpy(nd, a->data, (size_t)(a->len * esz));
        a->data = nd; a->cap = cap;
    }
    memcpy((uint8_t*)a->data + a->len * esz, v, (size_t)esz);
    a->len++;
}

void ax_arr_resize_arena(ax_arena* ar, ax_arr* a, int64_t n, int64_t esz) {
    if (n < 0) n = 0;
    if (n > a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        while (cap < n) cap *= 2;
        void* nd = ax_arena_alloc(ar, cap * esz);
        if (a->len > 0 && a->data != NULL) memcpy(nd, a->data, (size_t)(a->len * esz));
        a->data = nd; a->cap = cap;
    }
    if (n > a->len && a->data != NULL)
        memset((uint8_t*)a->data + a->len * esz, 0, (size_t)((n - a->len) * esz));
    a->len = n;
}

void ax_arr_from_arena(ax_arena* ar, void* out, const void* src, int64_t n, int64_t esz) {
    ax_arr* a = (ax_arr*)out;
    a->len = n;
    a->cap = n;
    if (n <= 0) { a->data = NULL; return; }
    a->data = ax_arena_alloc(ar, n * esz);
    memcpy(a->data, src, (size_t)(n * esz));
}

ax_arr ax_arr_of_arena(ax_arena* ar, const void* src, int64_t n, int64_t esz) {
    ax_arr a;
    ax_arr_from_arena(ar, &a, src, n, esz);
    return a;
}

void ax_arr_insert_arena(ax_arena* ar, ax_arr* a, int64_t i, const void* v, int64_t esz) {
    if (i < 0 || i > a->len) return;
    if (a->len >= a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        void* nd = ax_arena_alloc(ar, cap * esz);
        if (a->len > 0) memcpy(nd, a->data, (size_t)(a->len * esz));
        a->data = nd; a->cap = cap;
    }
    if (i < a->len)
        memmove((uint8_t*)a->data + (i + 1) * esz,
                (uint8_t*)a->data + i * esz,
                (size_t)((a->len - i) * esz));
    memcpy((uint8_t*)a->data + i * esz, v, (size_t)esz);
    a->len++;
}

void ax_arr_merge_arena(ax_arena* ar, ax_arr* a, const ax_arr* b, int64_t esz) {
    if (b->len <= 0) return;
    int64_t need = a->len + b->len;
    if (need > a->cap) {
        int64_t cap = a->cap ? a->cap * 2 : 4;
        while (cap < need) cap *= 2;
        void* nd = ax_arena_alloc(ar, cap * esz);
        if (a->len > 0 && a->data != NULL) memcpy(nd, a->data, (size_t)(a->len * esz));
        a->data = nd; a->cap = cap;
    }
    memcpy((uint8_t*)a->data + a->len * esz, b->data, (size_t)(b->len * esz));
    a->len = need;
}

/* ---------- ax_write_stdout / ax_write_stderr 的外部回退定义 ---------- *
 * axrt.h 中二者为 static inline，供包含头文件的 TU 直接内联；本文件不
 * 包含 axrt.h（避免重复定义），在此提供等价的外部定义，供未能内联
 * 或取地址时链接。实现与 axrt.h 内联版严格保持一致。 */
void ax_write_stdout(ax_str s) {
    int64_t n = ax_str_len(s);
    if (n > 0) {
        const uint8_t* d = (s.tag & (1ULL << 63)) ? s.heap
            : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
        fwrite(d, 1, (size_t)n, stdout);
    }
}

void ax_write_stderr(ax_str s) {
    int64_t n = ax_str_len(s);
    if (n > 0) {
        const uint8_t* d = (s.tag & (1ULL << 63)) ? s.heap
            : (const uint8_t*)((const char*)(&s) + offsetof(ax_str, buf));
        fwrite(d, 1, (size_t)n, stderr);
    }
}
