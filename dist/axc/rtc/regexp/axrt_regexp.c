/* axrt_regexp.c -- axlang 运行时模块：正则表达式（对标 Go regexp，C regex.h POSIX）
 * 纯标准 C11，无 GNU/Clang 扩展。
 * 在 Windows 上 regex.h 不可用，此处为存根实现。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_REGEX_H
#include <regex.h>
#endif

/* 正则表达式句柄（Phase 3 内存治理）：ax_arr.data 指向一个 1 元素包装块，
   块内才是 regex_t*。这样句柄数组是"真数组"——作用域自动 drop 只释放
   包装块，ax_regexp_free 只释放 regex_t，两者释放不同的分配，可安全共存。
   ax_arr.len=1 表示有效。 */
#define RE_HANDLE(re) (*(regex_t**)((re).data))

/* 编译正则表达式 */
ax_arr ax_regexp_compile(ax_str pattern) {
#ifdef HAVE_REGEX_H
    regex_t* re = (regex_t*)ax_alloc(sizeof(regex_t));
    char* pat_cstr = (char*)ax_alloc(ax_str_len(pattern) + 1);
    memcpy(pat_cstr, ax_str_data(pattern), (size_t)ax_str_len(pattern));
    pat_cstr[ax_str_len(pattern)] = '\0';

    int rc = regcomp(re, pat_cstr, REG_EXTENDED | REG_NEWLINE);
    ax_free(pat_cstr);

    if (rc != 0) {
        ax_free(re);
        ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
        return empty;
    }

    void** wrap = (void**)ax_alloc(sizeof(void*));
    wrap[0] = (void*)re;
    ax_arr h; h.len = 1; h.cap = 1; h.data = wrap;
    return h;
#else
    (void)pattern;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

/* 判断是否完全匹配 */
int ax_regexp_match(ax_arr re, ax_str s) {
#ifdef HAVE_REGEX_H
    regex_t* r = RE_HANDLE(re);
    char* buf = (char*)ax_alloc(ax_str_len(s) + 1);
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';
    int rc = regexec(r, buf, 0, NULL, 0);
    ax_free(buf);
    return (rc == 0) ? 1 : 0;
#else
    (void)re; (void)s;
    return 0;
#endif
}

/* 查找首次匹配位置 */
int ax_regexp_find(ax_arr re, ax_str s) {
#ifdef HAVE_REGEX_H
    regex_t* r = RE_HANDLE(re);
    char* buf = (char*)ax_alloc(ax_str_len(s) + 1);
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';
    regmatch_t pm[1];
    int rc = regexec(r, buf, 1, pm, 0);
    ax_free(buf);
    if (rc != 0) return -1;
    return (int)pm[0].rm_so;
#else
    (void)re; (void)s;
    return -1;
#endif
}

/* 查找首次匹配范围 [start, end) */
ax_arr ax_regexp_find_index(ax_arr re, ax_str s) {
#ifdef HAVE_REGEX_H
    regex_t* r = RE_HANDLE(re);
    char* buf = (char*)ax_alloc(ax_str_len(s) + 1);
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';
    regmatch_t pm[1];
    int rc = regexec(r, buf, 1, pm, 0);
    ax_free(buf);

    ax_arr r2;
    if (rc != 0) {
        /* Phase 3：结果改为堆分配（原静态缓冲会被作用域自动 drop 误 free） */
        int64_t* nf = (int64_t*)ax_alloc(2 * (int64_t)sizeof(int64_t));
        nf[0] = -1; nf[1] = -1;
        r2.len = 2; r2.cap = 2; r2.data = nf;
        return r2;
    }
    int64_t* fd = (int64_t*)ax_alloc(2 * (int64_t)sizeof(int64_t));
    fd[0] = (int64_t)pm[0].rm_so;
    fd[1] = (int64_t)pm[0].rm_eo;
    r2.len = 2; r2.cap = 2; r2.data = fd;
    return r2;
#else
    (void)re; (void)s;
    int64_t* nf = (int64_t*)ax_alloc(2 * (int64_t)sizeof(int64_t));
    nf[0] = -1; nf[1] = -1;
    ax_arr r2; r2.len = 2; r2.cap = 2; r2.data = nf;
    return r2;
#endif
}

/* 替换所有匹配 */
ax_str ax_regexp_replace(ax_arr re, ax_str s, ax_str replacement) {
#ifdef HAVE_REGEX_H
    regex_t* r = RE_HANDLE(re);
    char* buf = (char*)ax_alloc(ax_str_len(s) + 1);
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';

    static char result[8192];
    int pos = 0;
    regmatch_t pm[1];
    const char* cur = buf;

    while (regexec(r, cur, 1, pm, 0) == 0) {
        int64_t match_start = (int64_t)pm[0].rm_so;
        int64_t match_end = (int64_t)pm[0].rm_eo;
        int64_t copy_len = match_start;
        if (pos + copy_len + (int64_t)ax_str_len(replacement) > 8190) break;
        memcpy(result + pos, cur, (size_t)copy_len);
        pos += (int)copy_len;
        memcpy(result + pos, ax_str_data(replacement), (size_t)ax_str_len(replacement));
        pos += (int)ax_str_len(replacement);
        cur += match_end;
    }
    int64_t rest = (int64_t)strlen(cur);
    if (pos + rest > 8190) rest = 8190 - pos;
    memcpy(result + pos, cur, (size_t)rest);
    pos += (int)rest;
    result[pos] = '\0';

    ax_free(buf);
    ax_str out = ax_str_from_bytes((const uint8_t*)result, pos);
    return out;
#else
    (void)re; (void)s; (void)replacement;
    return ax_str_empty();
#endif
}

/* 按正则表达式分割 */
ax_arr ax_regexp_split(ax_arr re, ax_str s) {
#ifdef HAVE_REGEX_H
    regex_t* r = RE_HANDLE(re);
    char* buf = (char*)ax_alloc(ax_str_len(s) + 1);
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';

    static ax_str parts[64];
    int n = 0;
    const char* cur = buf;
    regmatch_t pm[1];

    while (n < 63 && regexec(r, cur, 1, pm, 0) == 0) {
        int64_t match_start = (int64_t)pm[0].rm_so;
        parts[n].p = (const uint8_t*)cur;
        parts[n].len = match_start;
        n++;
        cur += (int64_t)pm[0].rm_eo;
    }
    parts[n].p = (const uint8_t*)cur;
    parts[n].len = (int64_t)strlen(cur);
    n++;

    /* parts[i].p 指向 buf 内部；buf 释放前必须为每个分片做独立拷贝，
       否则返回的 ax_arr 中全是悬垂指针（use-after-free）。 */
    ax_str* part_copy = (ax_str*)ax_alloc((size_t)n * sizeof(ax_str));
    for (int i = 0; i < n; i++) {
        part_copy[i] = parts[i].len > 0
            ? ax_str_from_bytes(parts[i].p, parts[i].len)
            : ax_str_empty();
    }
    ax_free(buf);

    ax_arr r; r.len = n; r.cap = n; r.data = part_copy;
    return r;
#else
    (void)re; (void)s;
    ax_arr empty; empty.len = 0; empty.cap = 0; empty.data = NULL;
    return empty;
#endif
}

/* 显式释放：只释放 regex_t 本体（regfree + ax_free）。句柄包装块由
   作用域自动 drop 释放（Phase 3：标量元素数组可安全 drop）——两者
   释放不同的分配，显式 free 与自动 drop 共存不双重释放。 */
void ax_regexp_free(ax_arr re) {
#ifdef HAVE_REGEX_H
    if (re.data != NULL) {
        regex_t* r = RE_HANDLE(re);
        if (r != NULL) {
            regfree(r);
            ax_free(r);
        }
    }
#else
    (void)re;
#endif
}
