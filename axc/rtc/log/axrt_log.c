/* axrt_log.c -- axlang 运行时模块：日志输出（对标 Go log，C stdio）
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"
#include <stdarg.h>
#include <time.h>

#ifndef Ldate
#define Ldate 1
#endif
#ifndef Ltime
#define Ltime 2
#endif

static int g_log_flags = 0;           /* Ldate | Ltime 等 */
static const char* g_log_prefix = ""; /* 日志前缀 */
static FILE* g_log_out = NULL;        /* 输出流，默认 stderr */

/* 格式化时间戳到缓冲区 */
static void log_format_time(char* buf, int cap) {
    time_t now = time(NULL);
    struct tm tm;
#ifdef _WIN32
    localtime_s(&tm, &now);
#else
    localtime_r(&now, &tm);
#endif
    snprintf(buf, cap, "%04d-%02d-%02d %02d:%02d:%02d",
             tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday,
             tm.tm_hour, tm.tm_min, tm.tm_sec);
}

static void log_write_prefix(void) {
    char time_buf[32];
    if (g_log_flags & Ldate) {
        log_format_time(time_buf, sizeof(time_buf));
        fprintf(g_log_out, "%s ", time_buf);
    }
    if (g_log_prefix[0] != '\0') {
        fprintf(g_log_out, "%s ", g_log_prefix);
    }
}

void ax_log_print(ax_str s) {
    if (g_log_out == NULL) g_log_out = stderr;
    if (g_log_flags & (Ldate | Ltime)) log_write_prefix();
    fwrite(ax_str_data(s), 1, (size_t)ax_str_len(s), g_log_out);
    fflush(g_log_out);
}

void ax_log_println(ax_str s) {
    if (g_log_out == NULL) g_log_out = stderr;
    if (g_log_flags & (Ldate | Ltime)) log_write_prefix();
    fwrite(ax_str_data(s), 1, (size_t)ax_str_len(s), g_log_out);
    fputc('\n', g_log_out);
    fflush(g_log_out);
}

void ax_log_printf(ax_str format, ax_str s) {
    if (g_log_out == NULL) g_log_out = stderr;
    if (g_log_flags & (Ldate | Ltime)) log_write_prefix();
    /* 简单的格式化：将 %s 替换为 s，其余原样输出 */
    for (int64_t i = 0; i < ax_str_len(format); i++) {
        if (ax_str_data(format)[i] == '%' && i + 1 < ax_str_len(format) && ax_str_data(format)[i + 1] == 's') {
            fwrite(ax_str_data(s), 1, (size_t)ax_str_len(s), g_log_out);
            i++;
        } else {
            fputc(ax_str_data(format)[i], g_log_out);
        }
    }
    fflush(g_log_out);
}

void ax_log_fatal(ax_str s) {
    ax_log_println(s);
    exit(1);
}

void ax_log_fatalf(ax_str format, ax_str s) {
    ax_log_printf(format, s);
    fputc('\n', g_log_out != NULL ? g_log_out : stderr);
    fflush(g_log_out != NULL ? g_log_out : stderr);
    exit(1);
}

void ax_log_set_prefix(ax_str prefix) {
    /* 复制前缀到静态缓冲区 */
    static char prefix_buf[256];
    int n = (int)ax_str_len(prefix);
    if (n > 255) n = 255;
    memcpy(prefix_buf, ax_str_data(prefix), (size_t)n);
    prefix_buf[n] = '\0';
    g_log_prefix = prefix_buf;
}

void ax_log_set_flags(int flags) {
    g_log_flags = flags;
}

void ax_log_set_output(ax_str path) {
    if (g_log_out != NULL && g_log_out != stderr) {
        fclose(g_log_out);
    }
    /* ax_str 转 C 字符串 */
    char path_buf[4096];
    int n = (int)ax_str_len(path);
    if (n > 4095) n = 4095;
    memcpy(path_buf, ax_str_data(path), (size_t)n);
    path_buf[n] = '\0';
    g_log_out = fopen(path_buf, "a");
    if (g_log_out == NULL) {
        g_log_out = stderr;
    }
}

/* 恐慌：打印日志后调用 abort() 终止程序 */
void ax_log_panic(ax_str s) {
    ax_log_println(s);
    abort();
}

void ax_log_panicf(ax_str format, ax_str s) {
    ax_log_printf(format, s);
    fputc('\n', g_log_out != NULL ? g_log_out : stderr);
    fflush(g_log_out != NULL ? g_log_out : stderr);
    abort();
}
