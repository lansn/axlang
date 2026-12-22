/* axrt_json.c -- axlang 运行时模块 */
#include "axrt.h"
#include "axrt_internal.h"


/* ================================================================ json（文稿 11.3）
 * 手写递归下降解析器。值域映射：
 *   object → ax_map（string → ax_box*）      array → ax_arr（元素 ax_box*）
 *   string → tag 14（payload ax_str）        int   → tag 2
 *   float  → tag 6                           true/false → tag 1
 *   null   → NULL（ax_box* 为空指针）
 */
typedef struct {
    const char* p;
    int64_t n, i;
    ax_str  emsg;   /* 解析错误信息（fail 时用） */
    int     epos;   /* 出错处字节下标 */
} jparse;


static void jskip_ws(jparse* j) {
    while (j->i < j->n) {
        char c = j->p[j->i];
        if (c == ' ' || c == '\t' || c == '\n' || c == '\r') j->i++;
        else break;
    }
}


static int jpeek(jparse* j) { return j->i < j->n ? (unsigned char)j->p[j->i] : -1; }


static int jfail(jparse* j, const char* what) {
    if (ax_str_len(j->emsg) == 0) {
        j->emsg = ax_str_from_cstr(what);
        j->epos = (int)j->i;
    }
    return 0;
}

/* 解码 \uXXXX（含 UTF-16 代理对），产出 UTF-8 到动态缓冲 */
typedef struct { uint8_t* p; int64_t n, cap; } jbuf;
static void jb_push(jbuf* b, uint8_t c) {
    if (b->n + 1 > b->cap) {
        b->cap = b->cap ? b->cap * 2 : 64;
        uint8_t* np = (uint8_t*)ax_alloc((int64_t)b->cap);
        memcpy(np, b->p, (size_t)b->n);
        if (b->p) ax_free(b->p);
        b->p = np;
    }
    b->p[b->n++] = c;
}
static void jb_utf8(jbuf* b, uint32_t cp) {
    if (cp < 0x80) jb_push(b, (uint8_t)cp);
    else if (cp < 0x800) {
        jb_push(b, (uint8_t)(0xC0 | (cp >> 6)));
        jb_push(b, (uint8_t)(0x80 | (cp & 0x3F)));
    } else if (cp < 0x10000) {
        jb_push(b, (uint8_t)(0xE0 | (cp >> 12)));
        jb_push(b, (uint8_t)(0x80 | ((cp >> 6) & 0x3F)));
        jb_push(b, (uint8_t)(0x80 | (cp & 0x3F)));
    } else {
        jb_push(b, (uint8_t)(0xF0 | (cp >> 18)));
        jb_push(b, (uint8_t)(0x80 | ((cp >> 12) & 0x3F)));
        jb_push(b, (uint8_t)(0x80 | ((cp >> 6) & 0x3F)));
        jb_push(b, (uint8_t)(0x80 | (cp & 0x3F)));
    }
}


static ax_str jstring(jparse* j) {
    /* 进入时 j->i 指向开引号 */
    j->i++; /* 跳过 " */
    jbuf b = {0};
    while (j->i < j->n) {
        unsigned char c = (unsigned char)j->p[j->i];
        if (c == '"') {
            j->i++;
            ax_str out = ax_str_from_bytes(b.p, b.n);
            if (b.p) ax_free(b.p);
            return out;
        }
        if (c == '\\') {
            j->i++;
            if (j->i >= j->n) { jfail(j, "unterminated escape"); break; }
            char e = j->p[j->i++];
            switch (e) {
            case '"':  jb_push(&b, '"');  break;
            case '\\': jb_push(&b, '\\'); break;
            case '/':  jb_push(&b, '/');  break;
            case 'b':  jb_push(&b, '\b'); break;
            case 'f':  jb_push(&b, '\f'); break;
            case 'n':  jb_push(&b, '\n'); break;
            case 'r':  jb_push(&b, '\r'); break;
            case 't':  jb_push(&b, '\t'); break;
            case 'u': {
                uint32_t cp = 0;
                for (int k = 0; k < 4; k++) {
                    if (j->i >= j->n) { jfail(j, "bad \\u escape"); if (b.p) ax_free(b.p); return ax_str_empty(); }
                    char h = j->p[j->i++];
                    cp <<= 4;
                    if (h >= '0' && h <= '9') cp |= (uint32_t)(h - '0');
                    else if (h >= 'a' && h <= 'f') cp |= (uint32_t)(h - 'a' + 10);
                    else if (h >= 'A' && h <= 'F') cp |= (uint32_t)(h - 'A' + 10);
                    else { jfail(j, "bad \\u escape"); if (b.p) ax_free(b.p); return ax_str_empty(); }
                }
                if (cp >= 0xD800 && cp <= 0xDBFF && j->i + 1 < j->n
                    && j->p[j->i] == '\\' && j->p[j->i+1] == 'u') {
                    /* 高代理：尝试配对低代理 */
                    uint32_t lo = 0; int64_t save = j->i;
                    j->i += 2;
                    for (int k = 0; k < 4; k++) {
                        if (j->i >= j->n) { j->i = save; break; }
                        char h = j->p[j->i++];
                        lo <<= 4;
                        if (h >= '0' && h <= '9') lo |= (uint32_t)(h - '0');
                        else if (h >= 'a' && h <= 'f') lo |= (uint32_t)(h - 'a' + 10);
                        else if (h >= 'A' && h <= 'F') lo |= (uint32_t)(h - 'A' + 10);
                        else { j->i = save; break; }
                    }
                    if (lo >= 0xDC00 && lo <= 0xDFFF)
                        cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                }
                jb_utf8(&b, cp);
                break;
            }
            default: jfail(j, "unknown escape"); if (b.p) ax_free(b.p); return ax_str_empty();
            }
            continue;
        }
        jb_push(&b, c);
        j->i++;
    }
    jfail(j, "unterminated string");
    if (b.p) ax_free(b.p);
    return ax_str_empty();
}

static ax_box* jvalue(jparse* j);

static ax_box* jobject(jparse* j) {
    j->i++; /* { */
    ax_map m;
    ax_map_init(&m, 1, (int64_t)sizeof(ax_str), (int64_t)sizeof(ax_box*));
    jskip_ws(j);
    if (jpeek(j) == '}') { j->i++; return ax_box_new(0, &m, (int64_t)sizeof(ax_map)); }
    for (;;) {
        jskip_ws(j);
        if (jpeek(j) != '"') { jfail(j, "expected object key"); return NULL; }
        ax_str key = jstring(j);
        jskip_ws(j);
        if (jpeek(j) != ':') { jfail(j, "expected ':'"); return NULL; }
        j->i++;
        jskip_ws(j);
        ax_box* val = jvalue(j);
        if (val == NULL && ax_str_len(j->emsg) != 0) return NULL;
        /* JSON null 在 map<string, object> 里没有合法载体（object 不能是 null）：
           该键不入表 —— Get 返回 has=0，`== null` / `??` 都能安全生效。
           数组里保留 NULL 占位（位置必须保留）。 */
        if (val != NULL) ax_map_put(&m, &key, &val);
        jskip_ws(j);
        if (jpeek(j) == ',') { j->i++; continue; }
        if (jpeek(j) == '}') { j->i++; return ax_box_new(0, &m, (int64_t)sizeof(ax_map)); }
        jfail(j, "expected ',' or '}'");
        return NULL;
    }
}

static ax_box* jarray(jparse* j) {
    j->i++; /* [ */
    ax_arr a;
    ax_arr_init(&a);
    jskip_ws(j);
    if (jpeek(j) == ']') { j->i++; return ax_box_new(0, &a, (int64_t)sizeof(ax_arr)); }
    for (;;) {
        jskip_ws(j);
        ax_box* val = jvalue(j);
        if (val == NULL && ax_str_len(j->emsg) != 0) return NULL;
        ax_arr_push(&a, &val, (int64_t)sizeof(ax_box*));
        jskip_ws(j);
        if (jpeek(j) == ',') { j->i++; continue; }
        if (jpeek(j) == ']') { j->i++; return ax_box_new(0, &a, (int64_t)sizeof(ax_arr)); }
        jfail(j, "expected ',' or ']'");
        return NULL;
    }
}

static ax_box* jvalue(jparse* j) {
    jskip_ws(j);
    int c = jpeek(j);
    if (c == '{') return jobject(j);
    if (c == '[') return jarray(j);
    if (c == '"') {
        ax_str s = jstring(j);
        if (ax_str_len(j->emsg) != 0) return NULL;
        return ax_box_new(AX_TAG_STRING, &s, (int64_t)sizeof(ax_str));
    }
    if (c == 't') {
        if (j->i + 4 <= j->n && memcmp(j->p + j->i, "true", 4) == 0) {
            j->i += 4;
            int one = 1;
            return ax_box_new(AX_TAG_BOOL, &one, (int64_t)sizeof(int));
        }
        jfail(j, "bad literal"); return NULL;
    }
    if (c == 'f') {
        if (j->i + 5 <= j->n && memcmp(j->p + j->i, "false", 5) == 0) {
            j->i += 5;
            int zero = 0;
            return ax_box_new(AX_TAG_BOOL, &zero, (int64_t)sizeof(int));
        }
        jfail(j, "bad literal"); return NULL;
    }
    if (c == 'n') {
        if (j->i + 4 <= j->n && memcmp(j->p + j->i, "null", 4) == 0) {
            j->i += 4;
            return NULL;
        }
        jfail(j, "bad literal"); return NULL;
    }
    if (c == '-' || (c >= '0' && c <= '9')) {
        int64_t start = j->i;
        if (c == '-') j->i++;
        int isf = 0;
        while (j->i < j->n) {
            char d = j->p[j->i];
            if (d >= '0' && d <= '9') { j->i++; continue; }
            if (d == '.' || d == 'e' || d == 'E' || d == '+' || d == '-') {
                isf = (d == '.' || d == 'e' || d == 'E');
                j->i++;
                continue;
            }
            break;
        }
        char nb[64];
        int64_t len = j->i - start;
        if (len <= 0 || len >= 64) { jfail(j, "bad number"); return NULL; }
        memcpy(nb, j->p + start, (size_t)len);
        nb[len] = 0;
        if (isf) {
            double d = strtod(nb, NULL);
            return ax_box_new(AX_TAG_FLOAT, &d, (int64_t)sizeof(double));
        }
        int64_t v = strtoll(nb, NULL, 10);
        return ax_box_new(AX_TAG_INT, &v, (int64_t)sizeof(int64_t));
    }
    jfail(j, "unexpected character");
    return NULL;
}


/* 递归释放 JSON 解析树（ax_box*）。map 的 k 是 ax_str*（jstring 产出的堆 ax_str，
   其 p 指向字符串缓冲），v 是 ax_box**（指向嵌套 box 的指针副本）；
   数组的每个元素也是 ax_box**。必须逐层释放，否则 ax_map_free/ax_box_free
   只做一层 ax_free，会 leak 字符串缓冲与嵌套 box payload。 */
static void jfree_box(ax_box* b) {
    if (!b) return;
    int payload_freed = 0;
    if (b->size == (int64_t)sizeof(ax_map)) {
        ax_map* m = (ax_map*)b->payload;
        for (int64_t i = 0; i < m->len; i++) {
            /* key：ax_str* 结构体 + 其 p 字符串缓冲 */
            ax_str* ks = (ax_str*)m->entries[i].k;
            /* 仅堆串需释放 p 缓冲：SSO 内嵌串的 ax_str_data 返回形参栈帧地址，
             * ax_free 会破坏堆。与 axrt_file.c / axrt_str.c 同一套修正。 */
            if (ks) { if (ax_str_is_heap(*ks)) ax_free((void*)ks->heap); ax_free(ks); }
            /* value：ax_box** 指针副本 + 被指向的 box（递归） */
            ax_box** vb = (ax_box**)m->entries[i].v;
            if (vb) { jfree_box(*vb); ax_free(vb); }
        }
        ax_free(m->entries);
        ax_free(m->idx);
    } else if (b->size == (int64_t)sizeof(ax_arr)) {
        ax_arr* a = (ax_arr*)b->payload;
        for (int64_t i = 0; i < a->len; i++) {
            ax_box** vb = (ax_box**)((const uint8_t*)a->data + (size_t)i * sizeof(ax_box*));
            if (vb) { jfree_box(*vb); ax_free(vb); }
        }
        ax_free(a->data);
    } else if (b->tag == AX_TAG_STRING) {
        ax_str* s = (ax_str*)b->payload;
        if (s) { if (ax_str_is_heap(*s)) ax_free((void*)s->heap); ax_free(s); }
        payload_freed = 1; /* s 已释放，下面勿再 ax_free(b->payload) */
    }
    /* 标量（int/float/bool）：payload 本身无堆内存，直接释放；
       STRING 已在分支内释放完毕，跳过重复 free。 */
    if (!payload_freed) {
        ax_free(b->payload);
    }
    b->payload = NULL;
    ax_free(b);
}

ax_res_map ax_json_parse_result(ax_str s) {
    ax_res_map r;
    memset(&r, 0, sizeof r);
    jparse j;
    j.p = (const char*)ax_str_data(s);
    j.n = ax_str_len(s);
    j.i = 0;
    j.emsg = ax_str_empty();
    j.epos = 0;
    ax_box* v = jvalue(&j);
    if (ax_str_len(j.emsg) != 0) {
        jfree_box(v);
        r.tag = 0;
        r.u.err = ax_err_new(1, j.emsg);
        return r;
    }
    jskip_ws(&j);
    if (j.i != j.n) {
        jfree_box(v);
        r.tag = 0;
        r.u.err = ax_err_new(1, AX_S("trailing characters after value"));
        return r;
    }
    /* 解出来的顶层必须是 object（文稿 11.3：Parse 返回 map<string, object>） */
    if (v == NULL || v->size != (int64_t)sizeof(ax_map)) {
        jfree_box(v);
        r.tag = 0;
        r.u.err = ax_err_new(1, AX_S("top-level value must be an object"));
        return r;
    }
    /* 成功：把 map 内部所有权转移给 r.u.ok（memcpy 拷贝结构体，entries/idx/键值块归调用方）。
       box 内嵌的 ax_map 结构体拷贝（sizeof(ax_map) 字节）需显式释放，否则泄漏；
       内部条目归 r.u.ok 所有，由调用方 drop 时释放。 */
    r.tag = 1;
    memcpy(&r.u.ok, v->payload, sizeof(ax_map));
    ax_free(v->payload);   /* 释放 box 内嵌的 ax_map 结构体拷贝 */
    v->payload = NULL;     /* 所有权已转移：让 ax_box_free 只释放 box 封装层，不深释放 map 内部 */
    ax_box_free(v);
    return r;
}

/* ax_json_parse：对 ax 层 json.parse 的薄包装，直接返回 ax_map。
   出错时返回零初始化的空 map（调用方应先用 valid() 检查，或接受空 map）。 */
ax_map ax_json_parse(ax_str s) {
    ax_res_map r = ax_json_parse_result(s);
    if (r.tag != 1) {
        ax_map empty;
        memset(&empty, 0, sizeof(empty));
        return empty;
    }
    return r.u.ok;
}

/* stringify：标量 + map（size==sizeof(ax_map)）+ 数组（size==sizeof(ax_arr)）。
   遇到无法识别的复合值输出 null（不崩溃——stringify 是尽力而为的调试出口）。 */
static void jstr_escape(const ax_str s, ax_sb* out) {
    /* 追加转义后的带引号字符串 */
    static const char hex[] = "0123456789abcdef";
    ax_sb_push_cstr(out, "\"");
    for (int64_t i = 0; i < ax_str_len(s); i++) {
        unsigned char c = ax_str_data(s)[i];
        switch (c) {
        case '"':  ax_sb_push_cstr(out, "\\\""); break;
        case '\\': ax_sb_push_cstr(out, "\\\\"); break;
        case '\n': ax_sb_push_cstr(out, "\\n");  break;
        case '\r': ax_sb_push_cstr(out, "\\r");  break;
        case '\t': ax_sb_push_cstr(out, "\\t");  break;
        default:
            if (c < 0x20) {
                char b[8];
                b[0] = '\\'; b[1] = 'u'; b[2] = '0'; b[3] = '0';
                b[4] = hex[(c >> 4) & 0xF]; b[5] = hex[c & 0xF]; b[6] = 0;
                ax_sb_push_cstr(out, b);
            } else {
                ax_sb_push_byte(out, ax_str_data(s)[i]);
            }
        }
    }
    ax_sb_push_cstr(out, "\"");
}


static void jstringify_box(const ax_box* b, ax_sb* out) {
    if (b == NULL) { ax_sb_push_cstr(out, "null"); return; }
    if (b->tag == AX_TAG_BOOL) {
        int v = *(const int*)b->payload;
        ax_sb_push_cstr(out, v ? "true" : "false");
        return;
    }
    if (b->tag == AX_TAG_INT) {
        ax_sb_push_int(out, *(const int64_t*)b->payload);
        return;
    }
    if (b->tag == AX_TAG_FLOAT) {
        ax_sb_push_f64(out, *(const double*)b->payload);
        return;
    }
    if (b->tag == AX_TAG_STRING) {
        jstr_escape(*(const ax_str*)b->payload, out);
        return;
    }
    if (b->size == (int64_t)sizeof(ax_map)) {
        const ax_map* m = (const ax_map*)b->payload;
        ax_sb_push_cstr(out, "{");
        for (int64_t i = 0; i < m->len; i++) {
            if (i > 0) ax_sb_push_cstr(out, ",");
            jstr_escape(*(const ax_str*)m->entries[i].k, out);
            ax_sb_push_cstr(out, ":");
            jstringify_box(*(ax_box* const*)m->entries[i].v, out);
        }
        ax_sb_push_cstr(out, "}");
        return;
    }
    if (b->size == (int64_t)sizeof(ax_arr)) {
        const ax_arr* a = (const ax_arr*)b->payload;
        ax_sb_push_cstr(out, "[");
        for (int64_t i = 0; i < a->len; i++) {
            if (i > 0) ax_sb_push_cstr(out, ",");
            jstringify_box(*(ax_box* const*)((const uint8_t*)a->data
                + (size_t)i * sizeof(ax_box*)), out);
        }
        ax_sb_push_cstr(out, "]");
        return;
    }
    ax_sb_push_cstr(out, "null");
}


ax_str ax_json_stringify(ax_box* v) {
    ax_sb sb;
    ax_sb_init(&sb);
    jstringify_box(v, &sb);
    return ax_sb_finish(&sb);
}

/* ---------- json.MarshalIndent：带缩进序列化 ---------- */
/* 写出当前层级的前缀+缩进 */

/* ---------- json.MarshalIndent：带缩进序列化 ---------- */
/* 写出当前层级的前缀+缩进 */
static void jpush_indent(ax_sb* out, ax_str prefix, ax_str indent,
                         int64_t level) {
    ax_sb_push(out, prefix);
    for (int64_t i = 0; i < level; i++) ax_sb_push(out, indent);
}


static void jstringify_indent_box(const ax_box* b, ax_sb* out,
                                  ax_str prefix, ax_str indent,
                                  int64_t level) {
    if (b == NULL) { jpush_indent(out, prefix, indent, level); ax_sb_push_cstr(out, "null"); return; }
    if (b->tag == AX_TAG_BOOL) {
        int v = *(const int*)b->payload;
        jpush_indent(out, prefix, indent, level);
        ax_sb_push_cstr(out, v ? "true" : "false");
        return;
    }
    if (b->tag == AX_TAG_INT) {
        jpush_indent(out, prefix, indent, level);
        ax_sb_push_int(out, *(const int64_t*)b->payload);
        return;
    }
    if (b->tag == AX_TAG_FLOAT) {
        jpush_indent(out, prefix, indent, level);
        ax_sb_push_f64(out, *(const double*)b->payload);
        return;
    }
    if (b->tag == AX_TAG_STRING) {
        jpush_indent(out, prefix, indent, level);
        jstr_escape(*(const ax_str*)b->payload, out);
        return;
    }
    if (b->size == (int64_t)sizeof(ax_map)) {
        const ax_map* m = (const ax_map*)b->payload;
        jpush_indent(out, prefix, indent, level);
        ax_sb_push_cstr(out, "{");
        if (m->len > 0) {
            ax_sb_push_cstr(out, "\n");
            for (int64_t i = 0; i < m->len; i++) {
                jpush_indent(out, prefix, indent, level + 1);
                jstr_escape(*(const ax_str*)m->entries[i].k, out);
                ax_sb_push_cstr(out, ": ");
                jstringify_indent_box(*(ax_box* const*)m->entries[i].v, out, prefix, indent, level + 1);
                if (i < m->len - 1) ax_sb_push_cstr(out, ",");
                ax_sb_push_cstr(out, "\n");
            }
            jpush_indent(out, prefix, indent, level);
        }
        ax_sb_push_cstr(out, "}");
        return;
    }
    if (b->size == (int64_t)sizeof(ax_arr)) {
        const ax_arr* a = (const ax_arr*)b->payload;
        jpush_indent(out, prefix, indent, level);
        ax_sb_push_cstr(out, "[");
        if (a->len > 0) {
            ax_sb_push_cstr(out, "\n");
            for (int64_t i = 0; i < a->len; i++) {
                jpush_indent(out, prefix, indent, level + 1);
                jstringify_indent_box(*(ax_box* const*)((const uint8_t*)a->data
                    + (size_t)i * sizeof(ax_box*)), out, prefix, indent, level + 1);
                if (i < a->len - 1) ax_sb_push_cstr(out, ",");
                ax_sb_push_cstr(out, "\n");
            }
            jpush_indent(out, prefix, indent, level);
        }
        ax_sb_push_cstr(out, "]");
        return;
    }
    jpush_indent(out, prefix, indent, level);
    ax_sb_push_cstr(out, "null");
}


ax_str ax_json_marshal_indent(ax_box* v, ax_str prefix, ax_str indent) {
    ax_sb sb;
    ax_sb_init(&sb);
    jstringify_indent_box(v, &sb, prefix, indent, 0);
    return ax_sb_finish(&sb);
}

/* ---------- json.Valid：判断 JSON 是否合法 ---------- */

/* ---------- json.Valid：判断 JSON 是否合法 ---------- */
static int jjson_valid(const char* p, int64_t n) {
    jparse j;
    j.p = p;
    j.n = n;
    j.i = 0;
    j.emsg = ax_str_empty();
    j.epos = 0;
    ax_box* v = jvalue(&j);
    int ok = (ax_str_len(j.emsg) == 0);
    if (ok) {
        jskip_ws(&j);
        ok = (j.i == j.n);
    }
    if (v) { jfree_box(v); }
    return ok;
}


int ax_json_valid(ax_str s) {
    return jjson_valid((const char*)ax_str_data(s), ax_str_len(s));
}


