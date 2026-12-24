/* axrt_kb.c -- axlang 运行时非阻塞键盘输入模块
 *
 * 提供 ax_kbhit() / ax_getch()，用于 axlang 标准库 std.io.kbHit() / std.io.getCh()。
 * 纯标准 C11，不使用任何 GNU/Clang 扩展，以便跨平台编译。
 *
 * Windows：基于 <conio.h> 的 _kbhit() / _getch()。
 * POSIX   ：基于 termios 将 stdin 设为非规范模式（无回显、无缓冲），
 *           配合 select() 检查可读性，实现真正的非阻塞单字符输入。
 */

#include "axrt.h"
#include "axrt_internal.h"

#include <stdio.h>
#include <stdlib.h>

#ifdef _WIN32
#include <conio.h>   /* _kbhit / _getch */
#else
#include <termios.h>
#include <unistd.h>
#include <sys/select.h>
#endif

/* ---------- Windows 实现 ---------- */
#ifdef _WIN32

int ax_kbhit(void) {
    return _kbhit() ? 1 : 0;
}

int ax_getch(void) {
    if (!_kbhit()) return -1;
    return _getch();
}

/* ---------- POSIX 实现 ---------- */
#else

/* 全局 termios 状态，用于在程序退出时恢复（atexit）。 */
static struct termios g_orig_tio;
static int g_tio_initialized = 0;

static void ax_kb_restore_tty(void) {
    if (g_tio_initialized) {
        tcsetattr(STDIN_FILENO, TCSANOW, &g_orig_tio);
        g_tio_initialized = 0;
    }
}

static int ax_kb_ensure_raw(void) {
    if (g_tio_initialized) return 0;
    if (!isatty(STDIN_FILENO)) return 0;   /* 非终端输入，按原样处理 */
    if (tcgetattr(STDIN_FILENO, &g_orig_tio) != 0) return -1;
    g_orig_tio = g_orig_tio;   /* 保留原始状态，由 atexit 恢复 */
    struct termios raw = g_orig_tio;
    /* 非规范模式：禁用回显、规范行处理、信号字符；VMIN=0 表示 read 立即返回 */
    raw.c_lflag &= ~(tcflag_t)(ECHO | ICANON | ISIG | IEXTEN);
    raw.c_cc[VMIN] = 0;
    raw.c_cc[VTIME] = 0;
    if (tcsetattr(STDIN_FILENO, TCSANOW, &raw) != 0) return -1;
    g_tio_initialized = 1;
    atexit(ax_kb_restore_tty);
    return 0;
}

int ax_kbhit(void) {
    if (ax_kb_ensure_raw() != 0) return 0;
    fd_set rfds;
    FD_ZERO(&rfds);
    FD_SET(STDIN_FILENO, &rfds);
    struct timeval tv;
    tv.tv_sec = 0;
    tv.tv_usec = 0;
    int n = select((int)(STDIN_FILENO + 1), &rfds, NULL, NULL, &tv);
    if (n > 0 && FD_ISSET(STDIN_FILENO, &rfds)) return 1;
    return 0;
}

int ax_getch(void) {
    if (ax_kb_ensure_raw() != 0) return -1;
    if (!ax_kbhit()) return -1;
    unsigned char ch;
    ssize_t n = read(STDIN_FILENO, &ch, 1);
    if (n <= 0) return -1;
    return (int)ch;
}

#endif /* _WIN32 */
