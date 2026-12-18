/* axrt_signal.c -- axlang 运行时模块：信号处理（对标 Go os/signal，C signal.h）
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef _WIN32
#else
#include <signal.h>
#endif

/* ================================================================ 信号处理 */

int ax_signal_signal(int signum, int handler) {
#ifdef _WIN32
    (void)signum; (void)handler;
    return -1;
#else
    void (*h)(int);
    if (handler == 0) h = SIG_DFL;   /* SIG_DFL = 0 */
    else if (handler == 1) h = SIG_IGN; /* SIG_IGN = 1 */
    else return -1;
    if (signal(signum, h) == SIG_ERR) return -1;
    return 0;
#endif
}

int ax_signal_ignore(int signum) {
#ifdef _WIN32
    (void)signum;
    return -1;
#else
    if (signal(signum, SIG_IGN) == SIG_ERR) return -1;
    return 0;
#endif
}

int ax_signal_reset(int signum) {
#ifdef _WIN32
    (void)signum;
    return -1;
#else
    if (signal(signum, SIG_DFL) == SIG_ERR) return -1;
    return 0;
#endif
}

int ax_signal_raise(int signum) {
#ifdef _WIN32
    (void)signum;
    return -1;
#else
    return raise(signum);
#endif
}

int ax_signal_kill(int pid, int signum) {
#ifdef _WIN32
    (void)pid; (void)signum;
    return -1;
#else
    return kill((pid_t)pid, signum);
#endif
}

int ax_signal_sigprocmask(int how, ax_arr set, ax_arr old_set) {
#ifdef _WIN32
    (void)how; (void)set; (void)old_set;
    return -1;
#else
    sigset_t new_set, old_mask;
    int i;

    if (set.data != NULL) {
        sigemptyset(&new_set);
        const int64_t* sigs = (const int64_t*)set.data;
        for (i = 0; i < set.len; i++) {
            sigaddset(&new_set, (int)sigs[i]);
        }
    } else {
        sigemptyset(&new_set);
    }

    int how_map;
    switch (how) {
        case 0: how_map = SIG_BLOCK;   break;
        case 1: how_map = SIG_UNBLOCK; break;
        case 2: how_map = SIG_SETMASK; break;
        default: return -1;
    }

    if (sigprocmask(how_map, &new_set, &old_mask) != 0) return -1;

    /* 输出旧掩码到 old_set 数组 */
    if (old_set.data != NULL) {
        int64_t* old_sigs = (int64_t*)old_set.data;
        int count = 0;
        for (i = 1; i < 64 && count < old_set.len; i++) {
            if (sigismember(&old_mask, i)) {
                old_sigs[count++] = i;
            }
        }
    }
    return 0;
#endif
}
