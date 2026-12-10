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
#include <string.h>

/* ---------- 类型前向声明（与 axrt.h 保持一致） ---------- */
typedef struct { const uint8_t* p; int64_t len; } ax_str;
typedef struct { int64_t len, cap; void* data; } ax_arr;
typedef struct ax_arena ax_arena;

/* ---------- 被调用的运行时函数声明（定义在 axrt_core.c / axrt_str.c / axrt_filepath.c） ---------- */
void*  ax_alloc(int64_t size);
void   ax_free(void* p);
void*  ax_arena_alloc(ax_arena* ar, int64_t size);

/* ---------- 字符串 static inline 外部定义 ---------- */

ax_str ax_str_empty(void) {
    static const uint8_t e = 0;
    ax_str s; s.p = &e; s.len = 0;
    return s;
}

int64_t ax_str_byte_len(ax_str s) { return s.len; }

int64_t ax_str_byte_at(ax_str s, int64_t i) {
    if (i < 0 || i >= s.len) return -1;
    return (int64_t)s.p[i];
}

int ax_str_eq(ax_str a, ax_str b) {
    if (a.len != b.len) return 0;
    if (a.len == 0) return 1;
    return memcmp(a.p, b.p, (size_t)a.len) == 0;
}

int ax_str_cmp(ax_str a, ax_str b) {
    int64_t n = a.len < b.len ? a.len : b.len;
    int r = n ? memcmp(a.p, b.p, (size_t)n) : 0;
    if (r != 0) return r < 0 ? -1 : 1;
    if (a.len == b.len) return 0;
    return a.len < b.len ? -1 : 1;
}

int ax_str_equal_fold(ax_str a, ax_str b) {
    if (a.len != b.len) return 0;
    for (int64_t i = 0; i < a.len; i++) {
        uint8_t ca = a.p[i] >= 'A' && a.p[i] <= 'Z' ? (uint8_t)(a.p[i] - 'A' + 'a') : a.p[i];
        uint8_t cb = b.p[i] >= 'A' && b.p[i] <= 'Z' ? (uint8_t)(b.p[i] - 'A' + 'a') : b.p[i];
        if (ca != cb) return 0;
    }
    return 1;
}

int ax_str_starts_with(ax_str s, ax_str prefix) {
    if (prefix.len == 0) return 1;
    if (prefix.len > s.len) return 0;
    return memcmp(s.p, prefix.p, (size_t)prefix.len) == 0 ? 1 : 0;
}

int ax_str_ends_with(ax_str s, ax_str suffix) {
    if (suffix.len == 0) return 1;
    if (suffix.len > s.len) return 0;
    return memcmp(s.p + s.len - suffix.len, suffix.p, (size_t)suffix.len) == 0 ? 1 : 0;
}

ax_str ax_str_of_bool(int v) {
    ax_str s;
    if (v) { s.p = (const uint8_t*)"true";  s.len = 4; }
    else   { s.p = (const uint8_t*)"false"; s.len = 5; }
    return s;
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
