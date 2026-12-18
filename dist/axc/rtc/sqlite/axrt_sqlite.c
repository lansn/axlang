/* axc/rtc/sqlite/axrt_sqlite.c —— axlang C 运行时 SQLite 原语
 *
 * 基于 libsqlite3，#ifdef HAVE_SQLITE3 守卫，未安装 SQLite 开发库时走 stub。
 * 纯 C11，不使用任何 GNU/Clang 扩展。
 *
 * 句柄约定：
 *   ax_sqlite_open   -> sqlite3*  (int64_t 句柄，失败 -1)
 *   ax_sqlite_prepare -> sqlite3_stmt* (int64_t 句柄，失败 -1)
 *   步进返回码：100=SQLITE_ROW，101=SQLITE_DONE，负值=错误
 */

#include "axrt.h"

#ifdef HAVE_SQLITE3
#include <sqlite3.h>
#include <string.h>
#include <stdlib.h>

int64_t ax_sqlite_open(ax_str dbPath) {
    sqlite3* db = NULL;
    /* ax_str 不带 '\0' 结尾，需拷贝到可修改缓冲区 */
    char* path = (char*)ax_alloc(ax_str_len(dbPath) + 1);
    if (path == NULL) return -1;
    memcpy(path, ax_str_data(dbPath), ax_str_len(dbPath));
    path[ax_str_len(dbPath)] = '\0';

    int rc = sqlite3_open(path, &db);
    ax_free(path);
    if (rc != SQLITE_OK) {
        if (db != NULL) sqlite3_close(db);
        return -1;
    }
    return (int64_t)(intptr_t)db;
}

int ax_sqlite_exec(int64_t db, ax_str sql) {
    sqlite3* pdb = (sqlite3*)(intptr_t)db;
    char* errmsg = NULL;

    char* sqlbuf = (char*)ax_alloc(ax_str_len(sql) + 1);
    if (sqlbuf == NULL) return -1;
    memcpy(sqlbuf, ax_str_data(sql), ax_str_len(sql));
    sqlbuf[ax_str_len(sql)] = '\0';

    int rc = sqlite3_exec(pdb, sqlbuf, NULL, NULL, &errmsg);
    ax_free(sqlbuf);
    if (errmsg != NULL) sqlite3_free(errmsg);
    return rc == SQLITE_OK ? 0 : -1;
}

int64_t ax_sqlite_prepare(int64_t db, ax_str sql) {
    sqlite3* pdb = (sqlite3*)(intptr_t)db;
    sqlite3_stmt* stmt = NULL;

    char* sqlbuf = (char*)ax_alloc(ax_str_len(sql) + 1);
    if (sqlbuf == NULL) return -1;
    memcpy(sqlbuf, ax_str_data(sql), ax_str_len(sql));
    sqlbuf[ax_str_len(sql)] = '\0';

    int rc = sqlite3_prepare_v2(pdb, sqlbuf, -1, &stmt, NULL);
    ax_free(sqlbuf);
    if (rc != SQLITE_OK) return -1;
    return (int64_t)(intptr_t)stmt;
}

int ax_sqlite_bind_text(int64_t stmt, int64_t idx, ax_str text) {
    sqlite3_stmt* pstmt = (sqlite3_stmt*)(intptr_t)stmt;
    char* buf = (char*)ax_alloc(ax_str_len(text) + 1);
    if (buf == NULL) return -1;
    memcpy(buf, ax_str_data(text), ax_str_len(text));
    buf[ax_str_len(text)] = '\0';
    int rc = sqlite3_bind_text(pstmt, (int)idx, buf, -1, SQLITE_TRANSIENT);
    ax_free(buf);
    return rc == SQLITE_OK ? 0 : -1;
}

int ax_sqlite_bind_int(int64_t stmt, int64_t idx, int64_t val) {
    sqlite3_stmt* pstmt = (sqlite3_stmt*)(intptr_t)stmt;
    int rc = sqlite3_bind_int64(pstmt, (int)idx, (sqlite3_int64)val);
    return rc == SQLITE_OK ? 0 : -1;
}

int ax_sqlite_step(int64_t stmt) {
    sqlite3_stmt* pstmt = (sqlite3_stmt*)(intptr_t)stmt;
    int rc = sqlite3_step(pstmt);
    if (rc == SQLITE_ROW) return 100;
    if (rc == SQLITE_DONE) return 101;
    return -1;
}

ax_str ax_sqlite_column_text(int64_t stmt, int64_t col) {
    sqlite3_stmt* pstmt = (sqlite3_stmt*)(intptr_t)stmt;
    const unsigned char* text = sqlite3_column_text(pstmt, (int)col);
    if (text == NULL) {
        ax_str empty = ax_str_empty();
        return empty;
    }
    int64_t len = (int64_t)strlen((const char*)text);
    uint8_t* buf = (uint8_t*)ax_alloc(len);
    if (buf == NULL) {
        ax_str empty = ax_str_empty();
        return empty;
    }
    memcpy(buf, text, len);
    ax_str_owned_remember(buf, len);  /* 登记所有权，使 ax_str_free 能在作用域退出时释放 */
    ax_str s = ax_str_make_heap((const uint8_t*)buf, len);
    return s;
}

int64_t ax_sqlite_column_int(int64_t stmt, int64_t col) {
    sqlite3_stmt* pstmt = (sqlite3_stmt*)(intptr_t)stmt;
    return (int64_t)sqlite3_column_int(pstmt, (int)col);
}

int64_t ax_sqlite_column_count(int64_t stmt) {
    sqlite3_stmt* pstmt = (sqlite3_stmt*)(intptr_t)stmt;
    return (int64_t)sqlite3_column_count(pstmt);
}

int ax_sqlite_finalize(int64_t stmt) {
    sqlite3_stmt* pstmt = (sqlite3_stmt*)(intptr_t)stmt;
    int rc = sqlite3_finalize(pstmt);
    return rc == SQLITE_OK ? 0 : -1;
}

int ax_sqlite_close(int64_t db) {
    sqlite3* pdb = (sqlite3*)(intptr_t)db;
    int rc = sqlite3_close(pdb);
    return rc == SQLITE_OK ? 0 : -1;
}

#else /* HAVE_SQLITE3 */

/* stub：未安装 SQLite 开发库时，所有原语返回错误码，不崩溃 */
int64_t ax_sqlite_open(ax_str dbPath) { (void)dbPath; return -1; }
int   ax_sqlite_exec(int64_t db, ax_str sql) { (void)db; (void)sql; return -1; }
int64_t ax_sqlite_prepare(int64_t db, ax_str sql) { (void)db; (void)sql; return -1; }
int   ax_sqlite_bind_text(int64_t stmt, int64_t idx, ax_str text) { (void)stmt; (void)idx; (void)text; return -1; }
int   ax_sqlite_bind_int(int64_t stmt, int64_t idx, int64_t val) { (void)stmt; (void)idx; (void)val; return -1; }
int   ax_sqlite_step(int64_t stmt) { (void)stmt; return -1; }
ax_str ax_sqlite_column_text(int64_t stmt, int64_t col) { (void)stmt; (void)col; ax_str s = { NULL, 0 }; return s; }
int64_t ax_sqlite_column_int(int64_t stmt, int64_t col) { (void)stmt; (void)col; return -1; }
int64_t ax_sqlite_column_count(int64_t stmt) { (void)stmt; return 0; }
int   ax_sqlite_finalize(int64_t stmt) { (void)stmt; return -1; }
int   ax_sqlite_close(int64_t db) { (void)db; return -1; }

#endif /* HAVE_SQLITE3 */
