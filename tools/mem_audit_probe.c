/* tools/mem_audit_probe.c —— 运行时内部真实泄漏量化探针
 *
 * 区分两类"未释放"：
 *   A) 设计特性：函数返回值由调用方持有，语言层无 free()（本探针手动 ax_free 归还）
 *   B) 真实泄漏：函数内部临时缓冲在返回时指针丢失，调用方无从释放
 *
 * 每个场景结束调用 ax_rt_dump_leaks()，用 "N leaked allocation(s)" 判定：
 *   若场景内所有"可归还"分配都已 ax_free，剩余计数即为内部真实泄漏数。
 *
 * 用法（单场景，避免相互干扰）：
 *   gcc -std=c11 -DAX_TRACK_MEM -I axc/rtc -o mem_audit_probe.exe \
 *       tools/mem_audit_probe.c $(find axc/rtc -name '*.c') \
 *       -lws2_32 -Wl,--allow-multiple-definition
 *   mem_audit_probe.exe <scene>
 *   2>&1 | grep "leaked allocation"
 * 场景：upper lower title map join replace repeat quote unquote sb arr map_grow arena
 */
#include "axrt.h"
#include <stdio.h>
#include <string.h>

static const char* scene;

int main(int argc, char** argv) {
    scene = argc > 1 ? argv[1] : "upper";
    ax_str s, r;

    if (!strcmp(scene, "upper")) {
        s = ax_str_from_cstr("HelloWorld-abcdefgh");
        r = ax_str_to_upper(s);                 /* 内部 buf + 返回 buf */
        ax_free(s.p); ax_free(r.p);             /* 归还两个"可归还"块 */
    } else if (!strcmp(scene, "lower")) {
        s = ax_str_from_cstr("HelloWorld-ABCDEFGH");
        r = ax_str_to_lower(s);
        ax_free(s.p); ax_free(r.p);
    } else if (!strcmp(scene, "title")) {
        s = ax_str_from_cstr("hello world foo bar");
        r = ax_str_title(s);
        ax_free(s.p); ax_free(r.p);
    } else if (!strcmp(scene, "map")) {
        s = ax_str_from_cstr("abcABCxyz");
        r = ax_str_map(s, ax_str_to_upper_rune);
        ax_free(s.p); ax_free(r.p);
    } else if (!strcmp(scene, "join")) {
        ax_str parts[3];
        parts[0] = ax_str_from_cstr("aa");
        parts[1] = ax_str_from_cstr("bb");
        parts[2] = ax_str_from_cstr("cc");
        s = ax_str_from_cstr("--");
        r = ax_str_join(s, parts, 3);
        ax_free(parts[0].p); ax_free(parts[1].p); ax_free(parts[2].p);
        ax_free(s.p); ax_free(r.p);
    } else if (!strcmp(scene, "replace")) {
        s = ax_str_from_cstr("a-b-c-d-e-f");
        ax_str old = ax_str_from_cstr("-");
        ax_str nw = ax_str_from_cstr("+");
        r = ax_str_replace(s, old, nw);
        ax_free(s.p); ax_free(old.p); ax_free(nw.p); ax_free(r.p);
    } else if (!strcmp(scene, "repeat")) {
        s = ax_str_from_cstr("ab");
        r = ax_str_repeat(s, 10);
        ax_free(s.p); ax_free(r.p);
    } else if (!strcmp(scene, "quote")) {
        s = ax_str_from_cstr("hello\tworld");
        r = ax_str_quote(s);
        ax_free(s.p); ax_free(r.p);
    } else if (!strcmp(scene, "unquote")) {
        s = ax_str_from_cstr("\"hello\\tworld\"");
        r = ax_str_unquote(s);
        ax_free(s.p); ax_free(r.p);
    } else if (!strcmp(scene, "sb")) {
        ax_sb b; ax_sb_init(&b);
        ax_sb_push_cstr(&b, "hello ");
        ax_sb_push_cstr(&b, "world ");
        ax_sb_push_int(&b, 12345);
        r = ax_sb_finish(&b);
        ax_free(r.p);   /* finish 已把 b.buf 置 NULL，若未 free b.buf 则泄漏 */
    } else if (!strcmp(scene, "arr")) {
        ax_arr a; ax_arr_init(&a);
        for (int i = 0; i < 100; i++) {
            int64_t v = i;
            ax_arr_push(&a, &v, (int64_t)sizeof v);
        }
        ax_free(a.data);  /* 归还最终缓冲；扩容丢掉的旧缓冲无法归还 */
    } else if (!strcmp(scene, "map_grow")) {
        ax_map m; ax_map_init(&m, 0, (int64_t)sizeof(int64_t), (int64_t)sizeof(int64_t));
        for (int i = 0; i < 100; i++) {
            int64_t k = i, v = i * 2;
            ax_map_put(&m, &k, &v);
        }
        /* 逐项归还 put 分配的键值副本（kc/vc），再归还最终 entries/idx。
           修复后扩容/重哈希丢掉的旧缓冲已由运行时释放，剩余应恰好 0。 */
        for (int64_t i = 0; i < m.len; i++) {
            ax_free(m.entries[i].k);
            ax_free(m.entries[i].v);
        }
        ax_free(m.entries); ax_free(m.idx);
    } else if (!strcmp(scene, "arena")) {
        ax_arena* ar = ax_arena_create();
        for (int i = 0; i < 50; i++) {
            void* p = ax_alloc(32);
            ax_arena_adopt(ar, p);
        }
        ax_arena_free(ar);  /* 期望零泄漏 */
    } else {
        fprintf(stderr, "unknown scene: %s\n", scene);
        return 2;
    }

    fprintf(stderr, "SCENE=%s\n", scene);
    ax_rt_dump_leaks();
    return 0;
}
