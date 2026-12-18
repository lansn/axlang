/* tools/thread_leak_probe.c —— AX_TRACK_MEM 追踪表线程安全 + thread 句柄泄漏回归探针
 *
 * 用途：验证 axrt 分配追踪表在多线程并发下的计数准确性，以及 thread join 后无句柄泄漏。
 * 编译（-DAX_TRACK_MEM 必须，链接全部 rtc C 源文件）：
 *   cd 项目根
 *   dist/gcc/bin/gcc.exe -std=c11 -DAX_TRACK_MEM -I axc/rtc \
 *     -o /tmp/probe.exe tools/thread_leak_probe.c $(find axc/rtc -name '*.c') \
 *     -lws2_32 -Wl,--allow-multiple-definition
 * 判定：
 *   1) 泄漏记录数应稳定等于 EXPECT_LEAKS（多线程计数不丢）；
 *   2) JOIN 段应报 no leaks detected（thread pack/handle 全部释放）。
 *
 * 注意：这是调试设施自检，不是用户程序内存泄漏测试。用户层 ax 值（字符串/map/切片）
 * 因语言无 GC、需显式管理，不在本探针范围。
 */
#include "axrt.h"
#include <stdio.h>

#define NTHREAD 8
#define NALLOC 60
#define EXPECT (NTHREAD * NALLOC)

static void alloc_worker(void* arg) {
    (void)arg;
    for (int i = 0; i < NALLOC; i++) {
        ax_alloc(24);   /* 故意不释放 */
    }
}

static void noop(void* arg) { (void)arg; }

int main(void) {
    /* 阶段1：8 线程并发分配不释放 → 追踪表应稳定记录 EXPECT 条 */
    ax_thread* ts[NTHREAD];
    for (int i = 0; i < NTHREAD; i++) ts[i] = ax_thread_create(alloc_worker, (void*)0);
    for (int i = 0; i < NTHREAD; i++) ax_thread_join(ts[i]);
    fprintf(stderr, "EXPECT_LEAKS=%d\n", EXPECT);
    ax_rt_dump_leaks();   /* 期望：EXPECT 条，不多不少 */

    /* 阶段2：200 次空线程 create/join → 期望 0 泄漏（句柄/pack 全释放）。
       由于阶段1 故意留了 EXPECT 条记录，这里用计数增量判断：
       dump 仍应报 EXPECT 条（不额外增加）。*/
    for (int i = 0; i < 200; i++) {
        ax_thread* t = ax_thread_create(noop, (void*)0);
        ax_thread_join(t);
    }
    fprintf(stderr, "JOIN_DONE=200 (expect leaks still %d)\n", EXPECT);
    ax_rt_dump_leaks();   /* 期望：仍是 EXPECT 条，未增加 */
    return 0;
}
