/* axrt_env.c -- axlang env 模块 C 运行时实现（对标 Go os 环境变量增值功能）
 * 纯标准 C11，不使用任何 GNU/Clang 扩展。
 */

#include "axrt.h"
#include "axrt_internal.h"
#if defined(_WIN32)
#include <wchar.h>   /* wcslen：遍历宽字符环境块 */
#endif

/* ---------------- env_expand：展开 $VAR 和 ${VAR} ---------------- */

ax_str ax_env_expand(ax_str s) {
    ax_sb sb;
    ax_sb_init(&sb);

    int64_t i = 0;
    while (i < ax_str_len(s)) {
        if (ax_str_data(s)[i] == (uint8_t)'$') {
            /* 检查是否为 ${VAR} 形式 */
            if (i + 1 < ax_str_len(s) && ax_str_data(s)[i + 1] == (uint8_t)'{') {
                int64_t j = i + 2;
                while (j < ax_str_len(s) && ax_str_data(s)[j] != (uint8_t)'}') j++;
                if (j < ax_str_len(s)) {
                    /* 找到闭合的 } */
                    int64_t name_len = j - i - 2;
                    char namebuf[256];
                    if (name_len > 0 && (int64_t)sizeof namebuf - 1 > name_len) {
                        memcpy(namebuf, ax_str_data(s) + i + 2, (size_t)name_len);
                        namebuf[name_len] = 0;
                        ax_str val = ax_env_utf8(namebuf);
                        ax_sb_push(&sb, val);
                        ax_str_free(&val);
                    }
                    i = j + 1;
                    continue;
                }
                /* 没有闭合的 }，将 $ 原样输出 */
            } else {
                /* $VAR 形式：读取后面的标识符字符 */
                int64_t j = i + 1;
                while (j < ax_str_len(s) &&
                       ((ax_str_data(s)[j] >= (uint8_t)'a' && ax_str_data(s)[j] <= (uint8_t)'z') ||
                        (ax_str_data(s)[j] >= (uint8_t)'A' && ax_str_data(s)[j] <= (uint8_t)'Z') ||
                        (ax_str_data(s)[j] >= (uint8_t)'0' && ax_str_data(s)[j] <= (uint8_t)'9') ||
                        ax_str_data(s)[j] == (uint8_t)'_')) {
                    j++;
                }
                if (j > i + 1) {
                    int64_t name_len = j - i - 1;
                    char namebuf[256];
                    if ((int64_t)sizeof namebuf - 1 > name_len) {
                        memcpy(namebuf, ax_str_data(s) + i + 1, (size_t)name_len);
                        namebuf[name_len] = 0;
                        ax_str val = ax_env_utf8(namebuf);
                        ax_sb_push(&sb, val);
                        ax_str_free(&val);
                    }
                    i = j;
                    continue;
                }
            }
            /* 不是合法的环境变量引用，将 $ 原样输出 */
            {
                ax_str one = ax_str_make_lit((const uint8_t*)(ax_str_data(s) + i), 1);
                ax_sb_push(&sb, one);
            }
            i++;
        } else {
            /* 累积连续的非 $ 字符块 */
            int64_t j = i + 1;
            while (j < ax_str_len(s) && ax_str_data(s)[j] != (uint8_t)'$') j++;
            ax_str block = ax_str_make_lit((const uint8_t*)(ax_str_data(s) + i), j - i);
            ax_sb_push(&sb, block);
            i = j;
        }
    }

    return ax_sb_finish(&sb);
}

/* ---------------- env_clearenv：清除所有环境变量 ---------------- */

int ax_env_clearenv(void) {
#if defined(_WIN32)
    /* Windows 无 clearenv：先快照宽字符环境块的变量名（跳过 '=' 开头的盘符当前目录项），
       再逐个删除 Win32 环境变量并同步清空 CRT 环境块（与 ax_os_environ/ax_os_setenv 保持一致）。 */
    wchar_t* env = GetEnvironmentStringsW();
    if (!env) return 0;
    int cap = 64;
    int cnt = 0;
    wchar_t** names = (wchar_t**)malloc((size_t)cap * sizeof(wchar_t*));
    if (!names) {
        FreeEnvironmentStringsW(env);
        return 1;
    }
    const wchar_t* p = env;
    while (*p) {
        int len = (int)wcslen(p);
        if (p[0] != L'=') {
            const wchar_t* eq = wcschr(p, L'=');
            int nlen = eq ? (int)(eq - p) : len;
            if (nlen > 0) {
                if (cnt >= cap) {
                    int ncap = cap * 2;
                    wchar_t** nn = (wchar_t**)realloc(names, (size_t)ncap * sizeof(wchar_t*));
                    if (!nn) break;
                    names = nn;
                    cap = ncap;
                }
                wchar_t* copy = (wchar_t*)malloc(((size_t)nlen + 1) * sizeof(wchar_t));
                if (copy) {
                    memcpy(copy, p, (size_t)nlen * sizeof(wchar_t));
                    copy[nlen] = L'\0';
                    names[cnt++] = copy;
                }
            }
        }
        p += len + 1;
    }
    FreeEnvironmentStringsW(env);
    for (int i = 0; i < cnt; i++) {
        SetEnvironmentVariableW(names[i], NULL);
        size_t nl = wcslen(names[i]);
        wchar_t* kv = (wchar_t*)malloc((nl + 2) * sizeof(wchar_t));
        if (kv) {
            memcpy(kv, names[i], nl * sizeof(wchar_t));
            kv[nl] = L'=';
            kv[nl + 1] = L'\0';
            _wputenv(kv);
            free(kv);
        }
        free(names[i]);
    }
    free(names);
    return 0;
#else
    /* Unix/POSIX：使用 clearenv()（POSIX.1-2008） */
    extern char **environ;
    /* 逐个 unsetenv 比 clearenv() 更可移植（clearenv 并非所有系统都有） */
    for (char **p = environ; p && *p; ) {
        char *eq = strchr(*p, '=');
        if (eq) {
            size_t namelen = (size_t)(eq - *p);
            char *namebuf = (char*)malloc(namelen + 1);
            if (namebuf) {
                memcpy(namebuf, *p, namelen);
                namebuf[namelen] = 0;
                unsetenv(namebuf);
                ax_free(namebuf);
            }
            p = environ;
        } else {
            p++;
        }
    }
    return 0;
#endif
}

/* ---------------- env_exists：判断环境变量是否存在 ---------------- */

int ax_env_exists(ax_str key) {
    char buf[512];
    if (!ax_os_path_cstr(key, buf, (int)sizeof buf)) return 0;
#if defined(_WIN32)
    wchar_t wbuf[512];
    int i = 0;
    for (; buf[i] && i < 511; i++) wbuf[i] = (wchar_t)(unsigned char)buf[i];
    wbuf[i] = 0;
    DWORD n = GetEnvironmentVariableW(wbuf, NULL, 0);
    return n > 0 ? 1 : 0;
#else
    return getenv(buf) != NULL ? 1 : 0;
#endif
}

/* ---------------- env_all：返回所有环境变量 ---------------- */

ax_arr ax_env_all(void) {
    return ax_os_environ();
}
