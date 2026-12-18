/* axrt_os.c -- axlang 运行时模块 */
#include "axrt.h"
#include "axrt_internal.h"

#ifndef _WIN32
#include <sys/wait.h>   /* WIFEXITED / WEXITSTATUS：解析 system() 返回值 */
#include <unistd.h>     /* getpagesize / sysconf */
#endif


#ifdef _WIN32
static UINT ax_cp_out_saved = 0;
static UINT ax_cp_in_saved = 0;

static void ax_console_restore(void) {
    if (ax_cp_out_saved) SetConsoleOutputCP(ax_cp_out_saved);
    if (ax_cp_in_saved) SetConsoleCP(ax_cp_in_saved);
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
    wchar_t wname[64];
    int i = 0;
    for (; name[i] && i < 63; i++) wname[i] = (wchar_t)(unsigned char)name[i];
    wname[i] = 0;
    wchar_t wval[4096];
    DWORD n = GetEnvironmentVariableW(wname, wval, 4096);
    if (n == 0 || n >= 4096) return ax_str_empty();
    char buf[8192];
    int m = WideCharToMultiByte(CP_UTF8, 0, wval, (int)n, buf, (int)sizeof buf, NULL, NULL);
    if (m <= 0) return ax_str_empty();
    return ax_str_from_bytes((const uint8_t*)buf, (int64_t)m);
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
    char cwd[4096];
#if defined(_WIN32)
    if (!_getcwd(cwd, (int)sizeof cwd)) return ax_str_empty();
#else
    if (!getcwd(cwd, (size_t)sizeof cwd)) return ax_str_empty();
#endif
    return ax_str_from_cstr(cwd);
}


int ax_os_chdir(ax_str path) {
    char buf[4096];
    if (!ax_os_path_cstr(path, buf, (int)sizeof buf)) return 1;
#if defined(_WIN32)
    return _chdir(buf) == 0 ? 0 : 1;
#else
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


int ax_os_getppid(void) {
#if defined(_WIN32)
    return 0;  /* Windows 暂不提供父进程 ID */
#else
    return (int)getppid();
#endif
}


ax_str ax_os_hostname(void) {
    char buf[256];
#if defined(_WIN32)
    DWORD n = (DWORD)sizeof buf;
    if (!GetComputerNameA(buf, &n)) return ax_str_empty();
    return ax_str_from_cstr(buf);
#else
    if (gethostname(buf, sizeof buf) != 0) return ax_str_empty();
    return ax_str_from_cstr(buf);
#endif
}


ax_arr ax_os_environ(void) {
    ax_arr arr;
    ax_arr_init(&arr);
#if defined(_WIN32)
    /* <process.h> 已声明 _environ（dllimport），此处直接引用，避免重复声明属性冲突 */
    char **env = _environ;
#else
    extern char **environ;
    char **env = environ;
#endif
    for (char **p = env; p && *p; p++) {
        ax_str s = ax_str_from_cstr(*p);
        ax_arr_push(&arr, &s, (int64_t)sizeof(ax_str));
    }
    return arr;
}


int ax_os_setenv(ax_str name, ax_str value) {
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
#if defined(_WIN32)
    return _putenv(buf) == 0 ? 0 : 1;
#else
    char *eq = strchr(buf, '=');
    if (!eq) return 1;
    *eq = 0;
    int rc = setenv(buf, eq + 1, 1);
    *eq = '=';
    return rc == 0 ? 0 : 1;
#endif
}


int ax_os_unsetenv(ax_str name) {
    char buf[256];
    if (!ax_os_path_cstr(name, buf, (int)sizeof buf)) return 1;
#if defined(_WIN32)
    /* Windows 无 unsetenv，把值置空以模拟删除 */
    int n = (int)strlen(buf);
    buf[n] = '=';
    buf[n + 1] = 0;
    return _putenv(buf) == 0 ? 0 : 1;
#else
    return unsetenv(buf) == 0 ? 0 : 1;
#endif
}

/* ---------------- os 用户缓存目录 / 页面 / 用户身份 / 可执行文件扩展（对标 Go os） ---------------- */

/* 用户缓存目录：Windows 读 LOCALAPPDATA（未设置则 USERPROFILE）；Unix 读 XDG_CACHE_HOME（未设置则 $HOME/.cache） */
ax_str ax_os_user_cache_dir(void) {
#if defined(_WIN32)
    char buf[512];
    DWORD n = GetEnvironmentVariableA("LOCALAPPDATA", buf, (DWORD)sizeof buf);
    if (n == 0 || n >= (DWORD)sizeof buf) {
        return ax_os_getenv(AX_S("USERPROFILE"));
    }
    buf[n] = 0;
    return ax_str_from_cstr(buf);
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

/* 临时目录：Windows 读 TEMP（回退 TMP 再回退 "."）；Unix 读 TMPDIR（回退 /tmp），对标 Go os.TempDir */
ax_str ax_os_temp_dir(void) {
#if defined(_WIN32)
    const char *t = getenv("TEMP");
    if (!t || !*t) t = getenv("TMP");
    if (!t || !*t) t = ".";
    return ax_str_from_cstr(t);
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
    char buf[4096];
    DWORD n = GetModuleFileNameA(NULL, buf, (DWORD)sizeof buf);
    if (n == 0 || n >= (DWORD)sizeof buf) return ax_str_empty();
    buf[n] = 0;
    return ax_str_from_cstr(buf);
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

