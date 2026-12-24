/* axrt_time.c -- axlang 运行时 time 模块（纯标准 C11 + 平台 CRT，跨平台一致）
 *
 * time 值在 ax 层是内建具名类型，C 层为 int64_t 的 Unix 毫秒时间戳。
 * 本文件提供：
 *   - 本地/UTC 分量拆解 ax_time_parts、字段组装 ax_time_make（UTC 纯算术、本地 mktime）
 *   - 构造/比较/舍入/格式化/睡眠等基础原语（对标 Go time，无 GNU/Clang 扩展）
 *   - 旧版 strptime 风格解析 ax_time_parse_result（保留兼容）
 */
#include "axrt.h"
#include "axrt_internal.h"


/* ================================================================
 * 纯 C11 民用历法工具
 * ================================================================ */

/* 向下取整除法（C 的 / 向零截断，负数需修正以得到 floor） */
static int64_t ax_time_floor_div(int64_t a, int64_t b) {
    int64_t q = a / b;
    int64_t r = a % b;
    if (r != 0 && ((r < 0) != (b < 0))) q--;
    return q;
}

/* 民用日期 -> 1970-01-01 起的整数天数（Howard Hinnant 算法，任意年份，O(1)） */
static int64_t ax_time_days_from_civil(int64_t y, int64_t m, int64_t d) {
    y -= (m <= 2) ? 1 : 0;
    int64_t era = (y >= 0 ? y : y - 399) / 400;
    int64_t yoe = y - era * 400;                                   /* [0, 399] */
    int64_t doy = (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1;  /* [0, 365] */
    int64_t doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;           /* [0, 146096] */
    return era * 146097 + doe - 719468;
}

/* 1970-01-01 起整数天数 -> 民用年月日（Hinnant 逆算法，任意年份，O(1)） */
static void ax_time_civil_from_days(int64_t z, int64_t* y, int64_t* m, int64_t* d) {
    z += 719468;
    int64_t era = (z >= 0 ? z : z - 146096) / 146097;
    int64_t doe = z - era * 146097;                                        /* [0, 146096] */
    int64_t yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;   /* [0, 399] */
    int64_t yy = yoe + era * 400;
    int64_t doy = doe - (365 * yoe + yoe / 4 - yoe / 100);                 /* [0, 365] */
    int64_t mp = (5 * doy + 2) / 153;                                      /* [0, 11] */
    int64_t dd = doy - (153 * mp + 2) / 5 + 1;                             /* [1, 31] */
    int64_t mm = mp + (mp < 10 ? 3 : -9);                                  /* [1, 12] */
    *y = yy + (mm <= 2 ? 1 : 0);
    *m = mm;
    *d = dd;
}

/* 向下取整后的 Unix 秒 -> UTC 年月日时分秒（6 项，纯算术，不依赖 CRT，支持负时间戳） */
static void ax_time_utc_fields(int64_t sec_i, int64_t* f) {
    int64_t days = ax_time_floor_div(sec_i, 86400);
    int64_t rem = sec_i - days * 86400;
    int64_t y, m, d;
    ax_time_civil_from_days(days, &y, &m, &d);
    f[0] = y;
    f[1] = m;
    f[2] = d;
    f[3] = rem / 3600;
    f[4] = (rem % 3600) / 60;
    f[5] = rem % 60;
}

/* 本地时区年月日时分秒（f[0..5]）：成功返回 1，失败返回 0（调用方回退 UTC）。
 *   POSIX：localtime_r；
 *   Windows：FILETIME + FileTimeToSystemTime + SystemTimeToTzSpecificLocalTime
 *   （MS CRT 的 gmtime/localtime 不支持负 time_t，预 1970 时间须走 Win32 API）。 */
static int ax_time_local_fields(int64_t sec_i, int64_t* f) {
#if defined(_WIN32)
    int64_t ftms = sec_i * 1000 + 11644473600000LL;  /* 1601-01-01 起的毫秒 */
    if (ftms < 0) return 0;
    uint64_t ticks = (uint64_t)ftms * 10000ULL;     /* 100ns 单位 */
    FILETIME ft;
    ft.dwLowDateTime = (DWORD)(ticks & 0xFFFFFFFFULL);
    ft.dwHighDateTime = (DWORD)(ticks >> 32);
    SYSTEMTIME utc, loc;
    if (!FileTimeToSystemTime(&ft, &utc)) return 0;
    if (!SystemTimeToTzSpecificLocalTime(NULL, &utc, &loc)) return 0;
    f[0] = (int64_t)loc.wYear;
    f[1] = (int64_t)loc.wMonth;
    f[2] = (int64_t)loc.wDay;
    f[3] = (int64_t)loc.wHour;
    f[4] = (int64_t)loc.wMinute;
    f[5] = (int64_t)loc.wSecond;
    return 1;
#else
    time_t sec = (time_t)sec_i;
    struct tm tm;
    memset(&tm, 0, sizeof tm);
    if (!localtime_r(&sec, &tm)) return 0;
    f[0] = (int64_t)tm.tm_year + 1900;
    f[1] = (int64_t)tm.tm_mon + 1;
    f[2] = (int64_t)tm.tm_mday;
    f[3] = (int64_t)tm.tm_hour;
    f[4] = (int64_t)tm.tm_min;
    f[5] = (int64_t)tm.tm_sec;
    return 1;
#endif
}

/* 用分量填 struct tm（供 strftime 使用，绕开 CRT 对负时间戳的限制） */
static void ax_time_fill_tm(int64_t ms, int local, struct tm* tm) {
    int64_t sec_i = ax_time_floor_div(ms, 1000);
    int64_t f[6];
    ax_time_utc_fields(sec_i, f);
    if (local) {
        int64_t lf[6];
        if (ax_time_local_fields(sec_i, lf)) {
            for (int i = 0; i < 6; i++) f[i] = lf[i];
        }
    }
    int64_t days = ax_time_days_from_civil(f[0], f[1], f[2]);
    int64_t wday = (days + 4) % 7;
    if (wday < 0) wday += 7;
    memset(tm, 0, sizeof *tm);
    tm->tm_year = (int)(f[0] - 1900);
    tm->tm_mon = (int)(f[1] - 1);
    tm->tm_mday = (int)f[2];
    tm->tm_hour = (int)f[3];
    tm->tm_min = (int)f[4];
    tm->tm_sec = (int)f[5];
    tm->tm_wday = (int)wday;
    tm->tm_yday = (int)(days - ax_time_days_from_civil(f[0], 1, 1));
    tm->tm_isdst = -1;
}


/* ================================================================
 * 分量拆解 / 字段组装
 * ================================================================ */

/* 拆解 Unix 毫秒为 10 个分量（int[]，下标见 axrt.h 注释）：
 * utc != 0 输出 UTC；utc == 0 输出本地时区并附带偏移秒（本地 - UTC）。
 * 毫秒部分对负时间戳取 floor 归一化到 [0, 999]；日期用纯算术民用历，支持任意年份。 */
ax_arr ax_time_parts(int64_t ms, int64_t utc) {
    int64_t sec_i = ax_time_floor_div(ms, 1000);
    int64_t millis = ms - sec_i * 1000;
    int64_t f[6];
    ax_time_utc_fields(sec_i, f);
    int64_t zone = 0;
    if (!utc) {
        int64_t lf[6];
        if (ax_time_local_fields(sec_i, lf)) {
            for (int i = 0; i < 6; i++) f[i] = lf[i];
            int64_t ld = ax_time_days_from_civil(lf[0], lf[1], lf[2]);
            int64_t local_ep = ld * 86400 + lf[3] * 3600 + lf[4] * 60 + lf[5];
            zone = local_ep - sec_i;
        }
    }
    int64_t days = ax_time_days_from_civil(f[0], f[1], f[2]);
    int64_t yday = days - ax_time_days_from_civil(f[0], 1, 1);
    int64_t wday = (days + 4) % 7;
    if (wday < 0) wday += 7;
    int64_t vals[10];
    vals[0] = f[0];
    vals[1] = f[1];
    vals[2] = f[2];
    vals[3] = f[3];
    vals[4] = f[4];
    vals[5] = f[5];
    vals[6] = millis;
    vals[7] = wday;
    vals[8] = yday;
    vals[9] = zone;
    ax_arr out;
    ax_arr_init(&out);
    for (int i = 0; i < 10; i++) {
        ax_arr_push(&out, &vals[i], (int64_t)sizeof(int64_t));
    }
    return out;
}

/* 纯 C11 UTC 组装（任意年份、越界字段归一化，O(1)） */
static int64_t ax_time_make_utc(int64_t year, int64_t month, int64_t day,
                                int64_t hour, int64_t min, int64_t sec, int64_t nsec) {
    int64_t millis = ax_time_floor_div(nsec, 1000000);
    int64_t q = ax_time_floor_div(month - 1, 12);
    int64_t y = year + q;
    int64_t m = (month - 1) - q * 12 + 1;
    int64_t days = ax_time_days_from_civil(y, m, 1) + (day - 1);
    int64_t total_sec = days * 86400 + hour * 3600 + min * 60 + sec;
    return total_sec * 1000 + millis;
}

/* 按年月日时分秒纳秒组装 Unix 毫秒：
 *   local == 0：纯 C11 UTC 算术，O(1)；
 *   local != 0：本地时区墙钟 ->
 *     POSIX：mktime（tm_isdst=-1 自动判定夏令时，越界字段归一化）；
 *     Windows：先纯算术归一化字段，再 TzSpecificLocalTimeToSystemTime
 *     （支持 1601..30827 年与负 Unix 时间戳；MS CRT 的 mktime 不支持 1970 前）。 */
int64_t ax_time_make(int64_t year, int64_t month, int64_t day,
                     int64_t hour, int64_t min, int64_t sec, int64_t nsec,
                     int64_t local) {
    if (!local) {
        return ax_time_make_utc(year, month, day, hour, min, sec, nsec);
    }
#if defined(_WIN32)
    int64_t qsec = ax_time_floor_div(nsec, 1000000000LL);
    int64_t nrem = nsec - qsec * 1000000000LL;
    int64_t tmillis = nrem / 1000000LL;
    int64_t q = ax_time_floor_div(month - 1, 12);
    int64_t yy = year + q;
    int64_t mm = (month - 1) - q * 12 + 1;
    int64_t days = ax_time_days_from_civil(yy, mm, 1) + (day - 1);
    int64_t secOfDay = hour * 3600 + min * 60 + sec + qsec;
    int64_t dq = ax_time_floor_div(secOfDay, 86400);
    days += dq;
    secOfDay -= dq * 86400;
    int64_t ny, nm, nd;
    ax_time_civil_from_days(days, &ny, &nm, &nd);
    if (ny >= 1601 && ny <= 30827) {
        SYSTEMTIME st, utc;
        memset(&st, 0, sizeof st);
        memset(&utc, 0, sizeof utc);
        st.wYear = (WORD)ny;
        st.wMonth = (WORD)nm;
        st.wDay = (WORD)nd;
        st.wHour = (WORD)(secOfDay / 3600);
        st.wMinute = (WORD)((secOfDay % 3600) / 60);
        st.wSecond = (WORD)(secOfDay % 60);
        if (TzSpecificLocalTimeToSystemTime(NULL, &st, &utc)) {
            FILETIME ft;
            if (SystemTimeToFileTime(&utc, &ft)) {
                int64_t ticks = ((int64_t)ft.dwHighDateTime << 32) | (int64_t)ft.dwLowDateTime;
                int64_t unix_sec = ticks / 10000000LL - 11644473600LL;
                return unix_sec * 1000 + tmillis;
            }
        }
    }
    return ax_time_make_utc(year, month, day, hour, min, sec, nsec);
#else
    struct tm tm;
    memset(&tm, 0, sizeof tm);
    tm.tm_year = (int)(year - 1900);
    tm.tm_mon = (int)(month - 1);
    tm.tm_mday = (int)day;
    tm.tm_hour = (int)hour;
    tm.tm_min = (int)min;
    tm.tm_sec = (int)sec;
    tm.tm_isdst = -1;
    time_t t = mktime(&tm);
    return (int64_t)t * 1000 + ax_time_floor_div(nsec, 1000000);
#endif
}


/* ================================================================
 * 时钟 / 睡眠 / 构造 / 差值
 * ================================================================ */

/* 当前 Unix 毫秒（time 类型） */
int64_t ax_now_ms(void) {
#ifdef _WIN32
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    /* 1601-01-01 -> 1970-01-01：11644473600 秒 */
    int64_t t = ((int64_t)ft.dwHighDateTime << 32) | (int64_t)ft.dwLowDateTime;
    return t / 10000 - 11644473600000LL;
#else
    struct timeval tv;
    gettimeofday(&tv, NULL);
    return (int64_t)tv.tv_sec * 1000 + tv.tv_usec / 1000;
#endif
}

/* time.Now：当前 Unix 毫秒（time 类型，与 ax_now_ms 同值） */
int64_t ax_time_now(void) {
    return ax_now_ms();
}

void ax_time_sleep(int64_t ms) {
#ifdef _WIN32
    Sleep((DWORD)ms);
#else
    /* POSIX 2008 已废弃 usleep，用 nanosleep（time.h，axrt.h 已含） */
    if (ms > 0) {
        struct timespec ts;
        ts.tv_sec = (time_t)(ms / 1000);
        ts.tv_nsec = (long)((ms % 1000) * 1000000);
        nanosleep(&ts, (void*)0);
    }
#endif
}

/* time.Unix：sec 秒 + nsec 纳秒 -> Unix 毫秒（负纳秒按 floor 归一化） */
int64_t ax_time_from_unix(int64_t sec, int64_t nsec) {
    return sec * 1000 + ax_time_floor_div(nsec, 1000000);
}

/* time.UnixMilli：毫秒 -> Unix 毫秒（与 FromUnixMs 同义） */
int64_t ax_time_from_unix_ms(int64_t ms) {
    return ms;
}

/* time.UnixMicro：微秒 -> Unix 毫秒（向负无穷取整） */
int64_t ax_time_from_unix_us(int64_t us) {
    return ax_time_floor_div(us, 1000);
}

/* time.UnixNano：纳秒 -> Unix 毫秒（向负无穷取整） */
int64_t ax_time_from_unix_ns(int64_t nsec) {
    return ax_time_floor_div(nsec, 1000000);
}

/* time.Since：当前 Unix 毫秒 - t */
int64_t ax_time_since(int64_t t) {
    return ax_now_ms() - t;
}

/* time.Date：按 UTC 组装年月日时分秒纳秒 -> Unix 毫秒（纯算术，越界字段归一化） */
int64_t ax_time_date(int64_t year, int64_t month, int64_t day,
                     int64_t hour, int64_t min, int64_t sec, int64_t nsec) {
    return ax_time_make(year, month, day, hour, min, sec, nsec, 0);
}

/* time.Until：t - 当前 Unix 毫秒（t 在将来为正，已过去为负） */
int64_t ax_time_until(int64_t t) {
    return t - ax_now_ms();
}


/* ================================================================
 * 舍入 / 截断 / 比较 / 加减
 * ================================================================ */

/* time.Round：按 d 毫秒间隔四舍五入到最近的整数倍，d <= 0 时返回 t 本身。
 * C11 整数除法向零截断，分正负处理避免负数舍入偏差（半数远离零，同 Go）。 */
int64_t ax_time_round(int64_t t, int64_t d) {
    if (d <= 0) return t;
    int64_t half = d / 2;
    if (t >= 0) {
        return ((t + half) / d) * d;
    } else {
        return -(((-t) + half) / d) * d;
    }
}

/* time.Truncate：按 d 毫秒间隔向零截断到整数倍，d <= 0 时返回 t 本身。 */
int64_t ax_time_truncate(int64_t t, int64_t d) {
    if (d <= 0) return t;
    return (t / d) * d;
}

/* time.After：t 在 u 之后 -> 1，否则 0 */
int ax_time_after(int64_t t, int64_t u) {
    return t > u ? 1 : 0;
}

/* time.Before：t 在 u 之前 -> 1，否则 0 */
int ax_time_before(int64_t t, int64_t u) {
    return t < u ? 1 : 0;
}

/* time.Equal：t 与 u 相等 -> 1，否则 0 */
int ax_time_equal(int64_t t, int64_t u) {
    return t == u ? 1 : 0;
}

/* time.Compare：比较 t 与 u，-1/0/1 */
int ax_time_compare(int64_t t, int64_t u) {
    if (t < u) return -1;
    if (t > u) return 1;
    return 0;
}

/* time.Sub：t - u 的毫秒差 */
int64_t ax_time_sub(int64_t t, int64_t u) {
    return t - u;
}

/* time.Add：t + d 毫秒后的时间 */
int64_t ax_time_add(int64_t t, int64_t d) {
    return t + d;
}


/* ================================================================
 * 格式化（strftime，本地时区；缓冲区按需倍增避免长格式截断）
 * ================================================================ */

ax_str ax_time_format(int64_t ms, const char* fmt) {
    struct tm tm;
    ax_time_fill_tm(ms, 1, &tm);
    const char* f = (fmt && *fmt) ? fmt : "%Y-%m-%d %H:%M:%S";
    size_t cap = 128;
    for (;;) {
        char* buf = (char*)malloc(cap);
        if (!buf) return ax_str_empty();
        size_t n = strftime(buf, cap, f, &tm);
        if (n > 0) {
            ax_str r = ax_str_from_bytes((const uint8_t*)buf, (int64_t)n);
            free(buf);
            return r;
        }
        free(buf);
        if (cap >= 65536) return ax_str_empty();
        cap *= 2;
    }
}

ax_str ax_time_to_str(int64_t ms) {
    return ax_time_format(ms, "%Y-%m-%d %H:%M:%S");
}


/* ================================================================
 * 旧版解析（strptime 风格，保留兼容：%Y %m %d %H %M %S）
 * ================================================================ */

ax_res_time ax_time_parse_result(ax_str s, ax_str fmt) {
    ax_res_time r;
    int year = 1970, month = 1, day = 1, hour = 0, min = 0, sec = 0;
    const char* sp = (const char*)ax_str_data(s);
    const char* fp = (const char*)ax_str_data(fmt);
    int64_t slen = ax_str_len(s), flen = ax_str_len(fmt);
    int64_t si = 0, fi = 0;
    int ok = 1;

    while (fi < flen && si < slen && ok) {
        if (fp[fi] == '%' && fi + 1 < flen) {
            char spec = fp[fi + 1];
            fi += 2;
            int val = 0;
            int digits = 0;
            int max_digits = (spec == 'Y') ? 4 : 2;
            while (si < slen && sp[si] >= (uint8_t)'0' && sp[si] <= (uint8_t)'9' && digits < max_digits) {
                val = val * 10 + (sp[si] - (uint8_t)'0');
                si++;
                digits++;
            }
            if (digits == 0) { ok = 0; break; }
            switch (spec) {
                case 'Y': year = val; break;
                case 'm': month = val; break;
                case 'd': day = val; break;
                case 'H': hour = val; break;
                case 'M': min = val; break;
                case 'S': sec = val; break;
                default: ok = 0; break;
            }
            while (fi < flen && fp[fi] != (uint8_t)'%' && fp[fi] >= (uint8_t)'0' && fp[fi] <= (uint8_t)'9') fi++;
        } else {
            if (sp[si] == fp[fi]) { si++; fi++; }
            else { fi++; } /* 宽松匹配：格式字符跳过，不强制输入一一对应 */
        }
    }

    if (!ok || year < 1970 || month < 1 || month > 12 || day < 1 || day > 31 ||
        hour < 0 || hour > 23 || min < 0 || min > 59 || sec < 0 || sec > 59) {
        r.tag = 0;
        r.u.err = ax_err_new(1, AX_S("bad time format"));
        return r;
    }

    struct tm tm;
    memset(&tm, 0, sizeof(tm));
    tm.tm_year = year - 1900;
    tm.tm_mon = month - 1;
    tm.tm_mday = day;
    tm.tm_hour = hour;
    tm.tm_min = min;
    tm.tm_sec = sec;
    tm.tm_isdst = -1;
    time_t t = mktime(&tm);
    if (t == (time_t)-1) {
        r.tag = 0;
        r.u.err = ax_err_new(1, AX_S("bad time format"));
        return r;
    }
    r.tag = 1;
    r.u.ok = (int64_t)t * 1000;
    return r;
}
