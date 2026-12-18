/* axrt_tls.c -- axlang 运行时模块：TLS 客户端（对标 Go crypto/tls）
 * 依赖 OpenSSL SSL 库完成 TLS 握手、加密收发、证书验证。
 * 若系统未安装 OpenSSL（HAVE_OPENSSL 未定义），全部走 stub：
 * ctx 返回 -1，connect 返回 -1，send/recv 返回 -1/0，close 为空操作。
 * 纯标准 C11，无 GNU/Clang 扩展。
 *
 * 句柄约定（均以 int64_t 传递给 ax 层，类似 socket 句柄）：
 *   ax_tls_ctx_new   -> SSL_CTX* 作为 int64_t 句柄
 *   ax_tls_connect   -> ax_tls_conn* 作为 int64_t 句柄（内部持 SSL* + 底层 sock）
 *   ax_tls_send/recv -> 对 ax_tls_conn* 的 SSL* 进行 SSL_write/SSL_read
 *   ax_tls_close     -> 关闭 SSL + 底层 socket，ax_free 句柄结构体
 */
#include "axrt.h"
#include "axrt_internal.h"

#ifdef HAVE_OPENSSL
#include <openssl/ssl.h>
#include <openssl/err.h>
#endif

/* 平台无关的 socket 关闭 */
#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#pragma comment(lib, "ws2_32.lib")
#define AX_TLS_CLOSE_SOCK(s) closesocket((SOCKET)(s))
#else
#include <unistd.h>
#include <sys/socket.h>
#define AX_TLS_CLOSE_SOCK(s) close((int)(s))
#endif

/* TLS 连接句柄：内部持 OpenSSL SSL 对象与底层 TCP socket fd。 */
typedef struct {
    SSL* ssl;
    int64_t sock;
} ax_tls_conn;

/* 将 ax_str 转换为 null-terminated C 字符串（调用者用 ax_free 释放） */
static char* ax_tls_strdup(ax_str s) {
    char* buf = (char*)ax_alloc((int64_t)ax_str_len(s) + 1);
    if (!buf) return NULL;
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';
    return buf;
}

/* 将 socket 设置为发送/接收超时（毫秒）；<=0 表示阻塞（不设置超时） */
static int ax_tls_set_sock_timeout(int64_t sock, int64_t timeout_ms, int is_send) {
#ifdef _WIN32
    if (timeout_ms <= 0) return 0;
    DWORD timeout = (DWORD)timeout_ms;
    int rc;
    if (is_send) {
        rc = setsockopt((SOCKET)sock, SOL_SOCKET, SO_SNDTIMEO, (const char*)&timeout, sizeof(timeout));
    } else {
        rc = setsockopt((SOCKET)sock, SOL_SOCKET, SO_RCVTIMEO, (const char*)&timeout, sizeof(timeout));
    }
    return rc == 0 ? 0 : -1;
#else
    if (timeout_ms <= 0) return 0;
    struct timeval tv;
    tv.tv_sec = (long)(timeout_ms / 1000);
    tv.tv_usec = (long)((timeout_ms % 1000) * 1000);
    int rc;
    if (is_send) {
        rc = setsockopt(sock, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
    } else {
        rc = setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    }
    return rc == 0 ? 0 : -1;
#endif
}

/* 创建 SSL_CTX。verifyPeer：1=验证对端证书，0=不验证。
 * 返回 SSL_CTX* 作为 int64_t 句柄；失败返回 -1。 */
int64_t ax_tls_ctx_new(int64_t verifyPeer) {
#ifdef HAVE_OPENSSL
    SSL_CTX* ctx = SSL_CTX_new(TLS_client_method());
    if (!ctx) return -1;
    if (verifyPeer != 0) {
        SSL_CTX_set_verify(ctx, SSL_VERIFY_PEER, NULL);
        SSL_CTX_set_default_verify_paths(ctx);
    } else {
        SSL_CTX_set_verify(ctx, SSL_VERIFY_NONE, NULL);
    }
    return (int64_t)(intptr_t)ctx;
#else
    (void)verifyPeer;
    return -1;
#endif
}

/* 设置 CA 证书文件。0=成功，-1=失败。 */
int ax_tls_ctx_set_ca_file(int64_t ctx, ax_str caFile) {
#ifdef HAVE_OPENSSL
    SSL_CTX* c = (SSL_CTX*)(intptr_t)ctx;
    if (!c) return -1;
    char* path = ax_tls_strdup(caFile);
    if (!path) return -1;
    int rc = SSL_CTX_load_verify_locations(c, path, NULL) == 1 ? 0 : -1;
    ax_free(path);
    return rc;
#else
    (void)ctx; (void)caFile;
    return -1;
#endif
}

/* 释放 SSL_CTX。 */
void ax_tls_ctx_free(int64_t ctx) {
#ifdef HAVE_OPENSSL
    SSL_CTX* c = (SSL_CTX*)(intptr_t)ctx;
    if (c) SSL_CTX_free(c);
#else
    (void)ctx;
#endif
}

/* TCP 连接 + TLS 握手。返回 ax_tls_conn* 作为 int64_t 句柄；失败 -1。 */
int64_t ax_tls_connect(int64_t ctx, ax_str host, int64_t port, int64_t timeout_ms) {
#ifdef HAVE_OPENSSL
    SSL_CTX* c = (SSL_CTX*)(intptr_t)ctx;
    if (!c) return -1;

    /* 建立 TCP 连接（复用 ax_net_socket_connect，返回 sock fd） */
    int64_t sock = ax_net_socket_connect(host, port, timeout_ms);
    if (sock < 0) return -1;

    /* 为 socket 设置收发超时（供 SSL_connect / SSL_read / SSL_write 使用） */
    ax_tls_set_sock_timeout(sock, timeout_ms, 0);
    ax_tls_set_sock_timeout(sock, timeout_ms, 1);

    SSL* ssl = SSL_new(c);
    if (!ssl) {
        AX_TLS_CLOSE_SOCK(sock);
        return -1;
    }
    SSL_set_fd(ssl, (int)sock);

    int rc = SSL_connect(ssl);
    if (rc != 1) {
        SSL_free(ssl);
        AX_TLS_CLOSE_SOCK(sock);
        return -1;
    }

    ax_tls_conn* conn = (ax_tls_conn*)ax_alloc(sizeof(ax_tls_conn));
    if (!conn) {
        SSL_free(ssl);
        AX_TLS_CLOSE_SOCK(sock);
        return -1;
    }
    conn->ssl = ssl;
    conn->sock = sock;
    return (int64_t)(intptr_t)conn;
#else
    (void)ctx; (void)host; (void)port; (void)timeout_ms;
    return -1;
#endif
}

/* 发送数据。返回已发送字节数；失败 -1。 */
int64_t ax_tls_send(int64_t sslHandle, ax_str data) {
#ifdef HAVE_OPENSSL
    ax_tls_conn* conn = (ax_tls_conn*)(intptr_t)sslHandle;
    if (!conn || !conn->ssl || ax_str_len(data) <= 0) return -1;
    SSL* s = conn->ssl;
    const char* buf = (const char*)ax_str_data(data);
    int64_t total = 0;
    int64_t remaining = ax_str_len(data);
    while (remaining > 0) {
        int sent = SSL_write(s, buf + total, (int)remaining);
        if (sent <= 0) {
            int err = SSL_get_error(s, sent);
            if (err == SSL_ERROR_WANT_READ || err == SSL_ERROR_WANT_WRITE) {
                return total > 0 ? total : -1;
            }
            return total > 0 ? total : -1;
        }
        total += sent;
        remaining -= sent;
    }
    return total;
#else
    (void)sslHandle; (void)data;
    return -1;
#endif
}

/* 接收数据。返回已接收字节数；连接关闭返回 0；失败 -1。
 * 数据通过 ax_alloc 分配，写入 ax_str_data(*out_buf) / ax_str_len(*out_buf)；
 * 调用者使用完毕后需用 ax_str_free(out_buf) 释放。 */
int64_t ax_tls_recv(int64_t sslHandle, ax_str* out_buf, int64_t max_len, int64_t timeout_ms) {
#ifdef HAVE_OPENSSL
    if (!out_buf || max_len <= 0) return -1;
    ax_tls_conn* conn = (ax_tls_conn*)(intptr_t)sslHandle;
    if (!conn || !conn->ssl) return -1;
    SSL* s = conn->ssl;

    ax_str_free(out_buf);

    if (timeout_ms > 0 && conn->sock >= 0) {
        ax_tls_set_sock_timeout(conn->sock, timeout_ms, 0);
    }

    uint8_t* buf = (uint8_t*)ax_alloc((size_t)max_len);
    if (!buf) return -1;

    int rc = SSL_read(s, buf, (int)max_len);
    if (rc <= 0) {
        ax_free(buf);
        int err = SSL_get_error(s, rc);
        if (err == SSL_ERROR_ZERO_RETURN) return 0; /* 对端正常关闭 */
        return -1;
    }

    ax_str_owned_remember(buf, rc);
    *out_buf = ax_str_make_heap((const uint8_t*)buf, (int64_t)rc);
    return (int64_t)rc;
#else
    (void)sslHandle; (void)out_buf; (void)max_len; (void)timeout_ms;
    return -1;
#endif
}

/* 关闭 TLS 连接，释放 SSL 句柄、底层 socket 及 ax_tls_conn 结构体。 */
void ax_tls_close(int64_t sslHandle) {
#ifdef HAVE_OPENSSL
    ax_tls_conn* conn = (ax_tls_conn*)(intptr_t)sslHandle;
    if (!conn) return;
    if (conn->ssl) {
        SSL_shutdown(conn->ssl);
        SSL_free(conn->ssl);
    }
    if (conn->sock >= 0) {
        AX_TLS_CLOSE_SOCK(conn->sock);
    }
    ax_free(conn);
#else
    (void)sslHandle;
#endif
}
