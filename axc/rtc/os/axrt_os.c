/* axrt_os.c -- axlang 运行时模块 */
#include "axrt.h"
#include "axrt_internal.h"

#ifndef _WIN32
#include <sys/wait.h>   /* WIFEXITED / WEXITSTATUS：解析 system() 返回值 */
#include <unistd.h>     /* getpagesize / sysconf */
#endif


#ifdef _WIN32
#include <wchar.h>      /* wcslen：宽字符环境块/命令行长度 */
#include <tlhelp32.h>   /* CreateToolhelp32Snapshot：查询父进程 ID */
static UINT ax_cp_out_saved = 0;
static UINT ax_cp_in_saved = 0;

static void ax_console_restore(void) {
    if (ax_cp_out_saved) SetConsoleOutputCP(ax_cp_out_saved);
    if (ax_cp_in_saved) SetConsoleCP(ax_cp_in_saved);
}

/* 宽字符（UTF-16）→ ax_str（UTF-8）。wlen 为宽字符个数（不含 NUL）。 */
static ax_str ax_os_wide_to_utf8(const wchar_t* w, int wlen) {
    if (!w || wlen <= 0) return ax_str_empty();
    int need = WideCharToMultiByte(CP_UTF8, 0, w, wlen, NULL, 0, NULL, NULL);
    if (need <= 0) return ax_str_empty();
    char* buf = (char*)malloc((size_t)need);
    if (!buf) return ax_str_empty();
    int got = WideCharToMultiByte(CP_UTF8, 0, w, wlen, buf, need, NULL, NULL);
    ax_str r = ax_str_empty();
    if (got > 0) r = ax_str_from_bytes((const uint8_t*)buf, (int64_t)got);
    free(buf);
    return r;
}

/* ax_str（UTF-8）→ 以 NUL 结尾的宽字符串；成功返回 0，超长或非法返回 -1。 */
static int ax_os_utf8_to_wide(ax_str s, wchar_t* out, int cap) {
    int n = (int)ax_str_len(s);
    if (cap <= 0) return -1;
    if (n <= 0) { out[0] = L'\0'; return 0; }
    int need = MultiByteToWideChar(CP_UTF8, 0, (const char*)ax_str_data(s), n, NULL, 0);
    if (need <= 0 || need >= cap) return -1;
    int got = MultiByteToWideChar(CP_UTF8, 0, (const char*)ax_str_data(s), n, out, need);
    if (got <= 0) return -1;
    out[got] = L'\0';
    return 0;
}
#endif


void ax_console_utf8(void) {
#ifdef _WIN32
    if (_isatty(_fileno(stdout)) || _isatty(_fileno(stderr))) {
        UINT cp = GetConsoleOutputCP();
        if (cp != 0 && cp != CP_UTF8 && SetConsoleOutputCP(CP_UTF8)) {
            ax_cp_out_saved = cp;
            atexit(ax_console_restore);
        }
    }
    if (_isatty(_fileno(stdin))) {
        UINT cp = GetConsoleCP();
        if (cp != 0 && cp != CP_UTF8 && SetConsoleCP(CP_UTF8)) {
            ax_cp_in_saved = cp;
        }
    }
#endif
}

/* 读环境变量并统一成 UTF-8。
   Windows 的窄字符 getenv 返回 ANSI 代码页字节，中文夹具会变成 GBK，
   与源码里的 UTF-8 字面量混在一起就是乱码 —— 这里走宽字符接口再转 UTF-8。 */
ax_str ax_env_utf8(const char* name) {
#ifdef _WIN32
    wchar_t wname[256];
    int n = MultiByteToWideChar(CP_UTF8, 0, name, -1, wname, 256);
    if (n <= 0) return ax_str_empty();
    wchar_t wval[4096];
    DWORD m = GetEnvironmentVariableW(wname, wval, 4096);
    if (m == 0 || m >= 4096) return ax_str_empty();
    return ax_os_wide_to_utf8(wval, (int)m);
#else
    const char* v = getenv(name);
    return v ? ax_str_from_cstr(v) : ax_str_empty();
#endif
}


int ax_parse_i64(ax_str s, int64_t* out) {
    char buf[64];
    if (ax_str_len(s) <= 0 || ax_str_len(s) >= 63) return 0;
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = 0;
    char* end = NULL;
    long long v = strtoll(buf, &end, 10);
    if (!end || end == buf) return 0;
    while (*end == ' ' || *end == '\t') end++;
    if (*end != 0) return 0;
    *out = (int64_t)v;
    return 1;
}


int ax_parse_bool(ax_str s) {
    if (ax_str_len(s) == 4) {
        if (memcmp(ax_str_data(s), "true", 4) == 0) return 1;
    } else if (ax_str_len(s) == 5) {
        if (memcmp(ax_str_data(s), "false", 5) == 0) return 0;
    } else if (ax_str_len(s) == 1) {
        if (ax_str_data(s)[0] == (uint8_t)'1') return 1;
        if (ax_str_data(s)[0] == (uint8_t)'0') return 0;
    }
    return 0;
}


int ax_parse_f64(ax_str s, double* out) {
    char buf[64];
    if (ax_str_len(s) <= 0 || ax_str_len(s) >= 63) return 0;
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = 0;
    char* end = NULL;
    double v = strtod(buf, &end);
    if (!end || end == buf) return 0;
    while (*end == ' ' || *end == '\t') end++;
    if (*end != 0) return 0;
    *out = v;
    return 1;
}

int64_t str_to_i64(ax_str s) {
    int64_t v = 0;
    if (!ax_parse_i64(s, &v)) return 0;
    return v;
}


int ax_parse_int_base(ax_str s, int base) {
    char buf[64];
    if (ax_str_len(s) <= 0 || ax_str_len(s) >= 63) return 0;
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = 0;
    char* end = NULL;
    /* base<=0：按前缀自动判断（0x=16, 0=8, 否则=10），与 Go strconv 一致 */
    int b = base;
    if (b <= 0) {
        if (ax_str_len(s) >= 2 && buf[0] == '0' && (buf[1] == 'x' || buf[1] == 'X')) b = 16;
        else if (buf[0] == '0') b = 8;
        else b = 10;
    }
    long long v = strtoll(buf, &end, b);
    if (!end || end == buf) return 0;
    while (*end == ' ' || *end == '\t') end++;
    if (*end != 0) return 0;
    return (int)v;
}


ax_str ax_os_getenv(ax_str name) {
    char buf[256];
    if (!ax_os_path_cstr(name, buf, (int)sizeof buf)) return ax_str_empty();
    return ax_env_utf8(buf);
}

/* 用户主目录：Windows 读 USERPROFILE，Unix 读 HOME；未设置返回空串 */

/* 用户主目录：Windows 读 USERPROFILE，Unix 读 HOME；未设置返回空串 */
ax_str ax_os_user_home_dir(void) {
#if defined(_WIN32)
    return ax_os_getenv(AX_S("USERPROFILE"));
#else
    return ax_os_getenv(AX_S("HOME"));
#endif
}


void ax_os_exit(int code) {
    exit(code);
}

/* 命令行参数全局（由 main 包装器在进入用户 main 前设置） */

/* 命令行参数全局（由 main 包装器在进入用户 main 前设置） */
static ax_arr g_os_args;
static int  g_os_args_set = 0;


void ax_os_set_args(ax_arr* args) {
    if (!g_os_args_set) {
        g_os_args = *args;      /* 浅拷贝：data 指针由 main 端的 ax_arr 管理 */
        g_os_args_set = 1;
    }
}


ax_arr ax_os_args(void) {
    return g_os_args;
}


ax_str ax_os_getwd(void) {
#if defined(_WIN32)
    wchar_t cwd[4096];
    if (!_wgetcwd(cwd, 4096)) return ax_str_empty();
    return ax_os_wide_to_utf8(cwd, (int)wcslen(cwd));
#else
    char cwd[4096];
    if (!getcwd(cwd, (size_t)sizeof cwd)) return ax_str_empty();
    return ax_str_from_cstr(cwd);
#endif
}


int ax_os_chdir(ax_str path) {
#if defined(_WIN32)
    wchar_t wpath[4096];
    if (ax_os_utf8_to_wide(path, wpath, 4096) != 0) return 1;
    return _wchdir(wpath) == 0 ? 0 : 1;
#else
    char buf[4096];
    if (!ax_os_path_cstr(path, buf, (int)sizeof buf)) return 1;
    return chdir(buf) == 0 ? 0 : 1;
#endif
}

/* ---------------- os 进程/环境扩展（对标 Go os） ---------------- */


/* ---------------- os 进程/环境扩展（对标 Go os） ---------------- */

int ax_os_getpid(void) {
#if defined(_WIN32)
    return (int)GetCurrentProcessId();
#else
    return (int)getpid();
#endif
}


/* 父进程 ID：Windows 通过工具快照遍历进程表按当前 PID 找 th32ParentProcessID */
int ax_os_getppid(void) {
#if defined(_WIN32)
    DWORD pid = GetCurrentProcessId();
    HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snap == INVALID_HANDLE_VALUE) return 0;
    PROCESSENTRY32W pe;
    memset(&pe, 0, sizeof pe);
    pe.dwSize = (DWORD)sizeof pe;
    int ppid = 0;
    if (Process32FirstW(snap, &pe)) {
        do {
            if (pe.th32ProcessID == pid) {
                ppid = (int)pe.th32ParentProcessID;
                break;
            }
        } while (Process32NextW(snap, &pe));
    }
    CloseHandle(snap);
    return ppid;
#else
    return (int)getppid();
#endif
}


ax_str ax_os_hostname(void) {
#if defined(_WIN32)
    wchar_t wbuf[256];
    DWORD n = (DWORD)(sizeof wbuf / sizeof wbuf[0]);
    if (!GetComputerNameW(wbuf, &n)) return ax_str_empty();
    return ax_os_wide_to_utf8(wbuf, (int)n);
#else
    char buf[256];
    if (gethostname(buf, sizeof buf) != 0) return ax_str_empty();
    buf[sizeof buf - 1] = '\0';
    return ax_str_from_cstr(buf);
#endif
}


ax_arr ax_os_environ(void) {
    ax_arr arr;
    ax_arr_init(&arr);
#if defined(_WIN32)
    /* 遍历 Win32 宽字符环境块并按 UTF-8 输出，与 ax_os_getenv/ax_os_setenv 一致；
       跳过以 '=' 开头的内部盘符当前目录项（如 "=C:=C:\\..."）。 */
    wchar_t* env = GetEnvironmentStringsW();
    if (!env) return arr;
    const wchar_t* p = env;
    while (*p) {
        int len = (int)wcslen(p);
        if (p[0] != L'=') {
            ax_str s = ax_os_wide_to_utf8(p, len);
            if (ax_str_len(s) > 0) ax_arr_push(&arr, &s, (int64_t)sizeof(ax_str));
        }
        p += len + 1;
    }
    FreeEnvironmentStringsW(env);
#else
    extern char **environ;
    char **env = environ;
    for (char **p = env; p && *p; p++) {
        ax_str s = ax_str_from_cstr(*p);
        ax_arr_push(&arr, &s, (int64_t)sizeof(ax_str));
    }
#endif
    return arr;
}


int ax_os_setenv(ax_str name, ax_str value) {
#if defined(_WIN32)
    wchar_t wname[512];
    if (ax_os_utf8_to_wide(name, wname, 512) != 0) return 1;
    int vn = (int)ax_str_len(value);
    wchar_t* wval = (wchar_t*)malloc(((size_t)vn + 1) * sizeof(wchar_t));
    if (!wval) return 1;
    int ok = 1;
    if (vn == 0) {
        wval[0] = L'\0';
        ok = SetEnvironmentVariableW(wname, wval) ? 0 : 1;
    } else {
        int need = MultiByteToWideChar(CP_UTF8, 0, (const char*)ax_str_data(value), vn, NULL, 0);
        if (need > 0) {
            int got = MultiByteToWideChar(CP_UTF8, 0, (const char*)ax_str_data(value), vn, wval, need);
            if (got > 0) {
                wval[got] = L'\0';
                ok = SetEnvironmentVariableW(wname, wval) ? 0 : 1;
            }
        }
    }
    /* 同步 CRT 环境块，保证 C 运行库 getenv/_wgetenv 也能看到本次修改 */
    {
        size_t nl = wcslen(wname);
        size_t vl = (vn > 0 && ok == 0) ? wcslen(wval) : 0;
        wchar_t* kv = (wchar_t*)malloc((nl + 1 + vl + 1) * sizeof(wchar_t));
        if (kv) {
            memcpy(kv, wname, nl * sizeof(wchar_t));
            kv[nl] = L'=';
            if (vl > 0) memcpy(kv + nl + 1, wval, vl * sizeof(wchar_t));
            kv[nl + 1 + vl] = L'\0';
            _wputenv(kv);
            free(kv);
        }
    }
    free(wval);
    return ok;
#else
    char buf[512];
    if (!ax_os_path_cstr(name, buf, (int)sizeof buf)) return 1;
    int n = (int)strlen(buf);
    if (ax_str_len(value) > 0) {
        if (n + 1 + (int)ax_str_len(value) >= (int)sizeof buf) return 1;
        buf[n] = '=';
        memcpy(buf + n + 1, ax_str_data(value), (size_t)ax_str_len(value));
        buf[n + 1 + (int)ax_str_len(value)] = 0;
    } else {
        buf[n] = '=';
        buf[n + 1] = 0;
    }
    char *eq = strchr(buf, '=');
    if (!eq) return 1;
    *eq = 0;
    int rc = setenv(buf, eq + 1, 1);
    *eq = '=';
    return rc == 0 ? 0 : 1;
#endif
}


int ax_os_unsetenv(ax_str name) {
#if defined(_WIN32)
    wchar_t wname[512];
    if (ax_os_utf8_to_wide(name, wname, 512) != 0) return 1;
    int rc = SetEnvironmentVariableW(wname, NULL) ? 0 : 1;
    size_t nl = wcslen(wname);
    wchar_t* kv = (wchar_t*)malloc((nl + 2) * sizeof(wchar_t));
    if (kv) {
        memcpy(kv, wname, nl * sizeof(wchar_t));
        kv[nl] = L'=';
        kv[nl + 1] = L'\0';
        _wputenv(kv);
        free(kv);
    }
    return rc;
#else
    char buf[256];
    if (!ax_os_path_cstr(name, buf, (int)sizeof buf)) return 1;
    return unsetenv(buf) == 0 ? 0 : 1;
#endif
}

/* ---------------- os 用户缓存目录 / 页面 / 用户身份 / 可执行文件扩展（对标 Go os） ---------------- */

/* 用户缓存目录：Windows 读 LOCALAPPDATA（未设置则 USERPROFILE）；Unix 读 XDG_CACHE_HOME（未设置则 $HOME/.cache） */
ax_str ax_os_user_cache_dir(void) {
#if defined(_WIN32)
    ax_str v = ax_os_getenv(AX_S("LOCALAPPDATA"));
    if (ax_str_len(v) > 0) return v;
    return ax_os_getenv(AX_S("USERPROFILE"));
#else
    const char *xdg = getenv("XDG_CACHE_HOME");
    if (xdg && *xdg) return ax_str_from_cstr(xdg);
    const char *home = getenv("HOME");
    if (home && *home) {
        static char buf[1024];
        int n = snprintf(buf, (int)sizeof buf, "%s/.cache", home);
        if (n > 0 && n < (int)sizeof buf) return ax_str_from_cstr(buf);
    }
    return ax_str_empty();
#endif
}

/* 用户配置目录（对标 Go os.UserConfigDir）：
   Windows 读 APPDATA（未设置则 USERPROFILE）；
   Unix 读 XDG_CONFIG_HOME（未设置则 $HOME/.config） */
ax_str ax_os_user_config_dir(void) {
#if defined(_WIN32)
    ax_str v = ax_os_getenv(AX_S("APPDATA"));
    if (ax_str_len(v) > 0) return v;
    return ax_os_getenv(AX_S("USERPROFILE"));
#else
    const char *xdg = getenv("XDG_CONFIG_HOME");
    if (xdg && *xdg) return ax_str_from_cstr(xdg);
    const char *home = getenv("HOME");
    if (home && *home) {
        static char buf[1024];
        int n = snprintf(buf, (int)sizeof buf, "%s/.config", home);
        if (n > 0 && n < (int)sizeof buf) return ax_str_from_cstr(buf);
    }
    return ax_str_empty();
#endif
}

/* 临时目录：Windows 读 TEMP（回退 TMP 再回退 "."）；Unix 读 TMPDIR（回退 /tmp），对标 Go os.TempDir */
ax_str ax_os_temp_dir(void) {
#if defined(_WIN32)
    ax_str t1 = ax_os_getenv(AX_S("TEMP"));
    if (ax_str_len(t1) > 0) return t1;
    ax_str t2 = ax_os_getenv(AX_S("TMP"));
    if (ax_str_len(t2) > 0) return t2;
    return ax_str_from_cstr(".");
#else
    const char *t = getenv("TMPDIR");
    if (!t || !*t) t = "/tmp";
    return ax_str_from_cstr(t);
#endif
}

/* 系统页面大小（字节） */
int ax_os_getpagesize(void) {
#if defined(_WIN32)
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    return (int)si.dwPageSize;
#else
    return (int)getpagesize();
#endif
}

/* 用户 ID（Windows 暂无，返回 0） */
int ax_os_getuid(void) {
#if defined(_WIN32)
    return 0;
#else
    return (int)getuid();
#endif
}

/* 组 ID（Windows 暂无，返回 0） */
int ax_os_getgid(void) {
#if defined(_WIN32)
    return 0;
#else
    return (int)getgid();
#endif
}

/* 有效用户 ID（Windows 暂无，返回 0） */
int ax_os_geteuid(void) {
#if defined(_WIN32)
    return 0;
#else
    return (int)geteuid();
#endif
}

/* 有效组 ID（Windows 暂无，返回 0） */
int ax_os_getegid(void) {
#if defined(_WIN32)
    return 0;
#else
    return (int)getegid();
#endif
}

/* 用户所属组 ID 列表（Windows 返回空数组） */
ax_arr ax_os_getgroups(void) {
    ax_arr arr;
    ax_arr_init(&arr);
#if !defined(_WIN32)
    int ngroups = getgroups(0, NULL);
    if (ngroups > 0) {
        gid_t *groups = (gid_t*)malloc((size_t)ngroups * sizeof(gid_t));
        if (groups) {
            ngroups = getgroups(ngroups, groups);
            if (ngroups > 0) {
                for (int i = 0; i < ngroups; i++) {
                    int64_t v = (int64_t)groups[i];
                    ax_arr_push(&arr, &v, (int64_t)sizeof(int64_t));
                }
            }
            ax_free(groups);
        }
    }
#endif
    return arr;
}

/* 当前可执行文件路径 */
ax_str ax_os_executable(void) {
#if defined(_WIN32)
    wchar_t wbuf[4096];
    DWORD n = GetModuleFileNameW(NULL, wbuf, (DWORD)(sizeof wbuf / sizeof wbuf[0]));
    if (n == 0 || n >= (DWORD)(sizeof wbuf / sizeof wbuf[0])) return ax_str_empty();
    return ax_os_wide_to_utf8(wbuf, (int)n);
#else
    char buf[4096];
    ssize_t n = readlink("/proc/self/exe", buf, sizeof buf - 1);
    if (n < 0) return ax_str_empty();
    buf[n] = 0;
    return ax_str_from_cstr(buf);
#endif
}

/* ---------------- os.exec 模块（对标 Go os/exec，标准 C11 system/popen 实现） ---------------- */

#define AX_EXEC_MAX_CMDS 64

typedef struct {
    int    used;
    char*  name;   /* 命令名，null-terminated，malloc 分配 */
    char** argv;   /* 参数数组，argv[argc] == NULL，malloc 分配 */
    int    argc;
} ax_exec_cmd_t;

static ax_exec_cmd_t g_exec_cmds[AX_EXEC_MAX_CMDS];

/* 将 ax_str 复制为 malloc 分配的 null-terminated C 字符串 */
static char* ax_exec_strdup(ax_str s) {
    char* p = (char*)malloc((size_t)ax_str_len(s) + 1);
    if (!p) return NULL;
    memcpy(p, ax_str_data(s), (size_t)ax_str_len(s));
    p[ax_str_len(s)] = '\0';
    return p;
}

/* 释放命令条目占用的所有内存 */
static void ax_exec_cmd_free(ax_exec_cmd_t* c) {
    if (!c->used) return;
    free(c->name);
    c->name = NULL;
    if (c->argv) {
        for (int i = 0; i < c->argc; i++) {
            free(c->argv[i]);
        }
        free(c->argv);
        c->argv = NULL;
    }
    c->argc = 0;
    c->used = 0;
}

/* ax_os_exec_command：创建命令句柄，返回索引（0..AX_EXEC_MAX_CMDS-1），失败返回 -1 */
int ax_os_exec_command(ax_str name, ax_arr args) {
    int slot = -1;
    for (int i = 0; i < AX_EXEC_MAX_CMDS; i++) {
        if (!g_exec_cmds[i].used) { slot = i; break; }
    }
    if (slot < 0) return -1;

    ax_exec_cmd_t* c = &g_exec_cmds[slot];
    c->name = ax_exec_strdup(name);
    if (!c->name) return -1;

    c->argc = (int)args.len;
    c->argv = (char**)malloc((size_t)(c->argc + 1) * sizeof(char*));
    if (!c->argv) { free(c->name); c->name = NULL; return -1; }

    for (int i = 0; i < c->argc; i++) {
        ax_str* s = (ax_str*)ax_arr_at(&args, i, (int64_t)sizeof(ax_str), __FILE__, __LINE__, 0);
        if (!s) {
            for (int j = 0; j < i; j++) free(c->argv[j]);
            free(c->argv);
            free(c->name);
            c->name = NULL;
            c->argv = NULL;
            c->argc = 0;
            return -1;
        }
        c->argv[i] = ax_exec_strdup(*s);
        if (!c->argv[i]) {
            for (int j = 0; j <= i; j++) free(c->argv[j]);
            free(c->argv);
            free(c->name);
            c->name = NULL;
            c->argv = NULL;
            c->argc = 0;
            return -1;
        }
    }
    c->argv[c->argc] = NULL;
    c->used = 1;
    return slot;
}

/* 构建 shell 命令行字符串（命令名 + 空格 + 各参数），返回 malloc 分配的 null-terminated 字符串 */
static char* ax_exec_build_cmdline(const ax_exec_cmd_t* c) {
    int64_t total = (int64_t)strlen(c->name);
    for (int i = 0; i < c->argc; i++) {
        total += 1;                                   /* 空格 */
        total += (int64_t)strlen(c->argv[i]);
    }
    char* buf = (char*)malloc((size_t)(total + 1));
    if (!buf) return NULL;
    int64_t pos = 0;
    size_t nlen = strlen(c->name);
    memcpy(buf + pos, c->name, nlen);
    pos += (int64_t)nlen;
    for (int i = 0; i < c->argc; i++) {
        buf[pos++] = ' ';
        size_t alen = strlen(c->argv[i]);
        memcpy(buf + pos, c->argv[i], alen);
        pos += (int64_t)alen;
    }
    buf[pos] = '\0';
    return buf;
}

int ax_os_exec_run(int cmd) {
    if (cmd < 0 || cmd >= AX_EXEC_MAX_CMDS || !g_exec_cmds[cmd].used) return -1;
    const ax_exec_cmd_t* c = &g_exec_cmds[cmd];

    char* cmdline = ax_exec_build_cmdline(c);
    if (!cmdline) return -1;

    int rc = system(cmdline);
    free(cmdline);

    if (rc == -1) return -1;
#ifdef _WIN32
    return (int)(unsigned int)rc;
#else
    if (WIFEXITED(rc)) return WEXITSTATUS(rc);
    return -1;
#endif
}

ax_str ax_os_exec_output(int cmd) {
    if (cmd < 0 || cmd >= AX_EXEC_MAX_CMDS || !g_exec_cmds[cmd].used)
        return ax_str_empty();
    const ax_exec_cmd_t* c = &g_exec_cmds[cmd];

    char* cmdline = ax_exec_build_cmdline(c);
    if (!cmdline) return ax_str_empty();

    ax_sb sb;
    ax_sb_init(&sb);

#ifdef _WIN32
    FILE* fp = _popen(cmdline, "r");
#else
    FILE* fp = popen(cmdline, "r");
#endif
    free(cmdline);

    if (!fp) return ax_str_empty();

    char tmp[4096];
    size_t n;
    while ((n = fread(tmp, 1, sizeof(tmp), fp)) > 0) {
        ax_sb_push(&sb, ax_str_from_bytes((const uint8_t*)tmp, (int64_t)n));
    }
#ifdef _WIN32
    _pclose(fp);
#else
    pclose(fp);
#endif

    return ax_sb_finish(&sb);
}

/* ---------------- rand 模块（对标 Go math/rand） ---------------- */

