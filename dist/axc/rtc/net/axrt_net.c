/* axrt_net.c -- axlang 运行时 net/socket 模块 C 实现（对标 Go net）
 * 纯标准 C11，不使用任何 GNU/Clang 扩展。
 * 跨平台：Windows (Winsock2) / POSIX (sys/socket.h)
 * Socket 句柄在 ax 层映射为 int64_t（底层 fd / SOCKET）。
 *
 * 错误码约定：
 *   connect：成功返回 socket 句柄（int64_t），失败返回 -1
 *   send：    成功返回已发送字节数，失败返回 -1（可能返回部分已发送字节数）
 *   recv：    成功返回已接收字节数 (>0)，连接关闭返回 0，失败返回 -1
 *   close：   成功返回 0，失败返回 1
 *
 * ax_net_socket_recv 通过 ax_alloc 分配接收缓冲区，结果写入 ax_str_data(*out_buf) / ax_str_len(*out_buf)；
 * 调用者使用完毕后需用 ax_free((void*)ax_str_data(*out_buf)) 释放。
 */

#include "axrt.h"
#include "axrt_internal.h"

#ifdef _WIN32
#include <ws2tcpip.h>
#else
#include <sys/types.h>
#include <sys/socket.h>
#include <sys/select.h>   /* select/FD_SET：非阻塞 connect 等待可写 */
#include <netinet/in.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <fcntl.h>
#include <unistd.h>
#include <errno.h>
/* Winsock 习惯用法兼容层：POSIX 下 SOCKET 即 int，closesocket 即 close */
typedef int SOCKET;
#define INVALID_SOCKET (-1)
#define SOCKET_ERROR (-1)
#define closesocket(s) close(s)
#endif

/* ================================================================
 * Windows Socket 引用计数初始化（确保 WSAStartup/WSACleanup 成对调用）
 * ================================================================ */
#ifdef _WIN32
static int g_net_wsa_ref = 0;

static int ax_net_wsa_startup(void) {
    if (g_net_wsa_ref == 0) {
        WSADATA wsaData;
        int rc = WSAStartup(MAKEWORD(2, 2), &wsaData);
        if (rc != 0) return -1;
    }
    g_net_wsa_ref++;
    return 0;
}

static void ax_net_wsa_cleanup(void) {
    if (g_net_wsa_ref > 0) {
        g_net_wsa_ref--;
        if (g_net_wsa_ref == 0) {
            WSACleanup();
        }
    }
}
#endif

/* 将 ax_str 转换为 null-terminated C 字符串（调用者用 ax_free 释放） */
static char* ax_net_strdup(ax_str s) {
    char* buf = (char*)ax_alloc((int64_t)ax_str_len(s) + 1);
    if (!buf) return NULL;
    memcpy(buf, ax_str_data(s), (size_t)ax_str_len(s));
    buf[ax_str_len(s)] = '\0';
    return buf;
}

/* 设置 socket 的发送/接收超时（毫秒）；timeout_ms <= 0 表示不设置（阻塞） */
static int ax_net_set_timeout(int64_t sock, int64_t timeout_ms, int is_send) {
    if (timeout_ms <= 0) return 0;
#ifdef _WIN32
    DWORD timeout = (DWORD)timeout_ms;
    int rc;
    if (is_send) {
        rc = setsockopt((SOCKET)sock, SOL_SOCKET, SO_SNDTIMEO, (const char*)&timeout, sizeof(timeout));
    } else {
        rc = setsockopt((SOCKET)sock, SOL_SOCKET, SO_RCVTIMEO, (const char*)&timeout, sizeof(timeout));
    }
    return rc == 0 ? 0 : -1;
#else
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

/* 将 socket 设置为非阻塞/阻塞模式（blocking=1 阻塞，0 非阻塞） */
static int ax_net_set_blocking(int64_t sock, int blocking) {
#ifdef _WIN32
    u_long mode = blocking ? 0 : 1;
    return ioctlsocket((SOCKET)sock, FIONBIO, &mode) == 0 ? 0 : -1;
#else
    int flags = fcntl(sock, F_GETFL, 0);
    if (flags < 0) return -1;
    if (blocking) {
        flags &= ~O_NONBLOCK;
    } else {
        flags |= O_NONBLOCK;
    }
    return fcntl(sock, F_SETFL, flags) == 0 ? 0 : -1;
#endif
}

/* 带超时的 TCP 连接，返回 socket 句柄（int64_t），失败返回 -1 */
int64_t ax_net_socket_connect(ax_str host, int64_t port, int64_t timeout_ms) {
#ifdef _WIN32
    if (ax_net_wsa_startup() < 0) return -1;
#endif

    char* host_cstr = ax_net_strdup(host);
    if (!host_cstr) {
#ifdef _WIN32
        ax_net_wsa_cleanup();
#endif
        return -1;
    }

    int64_t sock = -1;

    /* 创建 socket */
#ifdef _WIN32
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) {
        ax_free(host_cstr);
        ax_net_wsa_cleanup();
        return -1;
    }
    sock = (int64_t)s;
#else
    int s = socket(AF_INET, SOCK_STREAM, 0);
    if (s < 0) {
        ax_free(host_cstr);
        return -1;
    }
    sock = (int64_t)s;
#endif

    int connected = 0;

    if (timeout_ms > 0) {
        /* 连接超时：非阻塞 connect + select 等待可写 */
        if (ax_net_set_blocking(sock, 0) != 0) {
#ifdef _WIN32
            closesocket((SOCKET)sock);
            ax_net_wsa_cleanup();
#else
            close(sock);
#endif
            ax_free(host_cstr);
            return -1;
        }
    }

    /* 解析地址 */
    struct addrinfo hints;
    struct addrinfo* res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;

    char port_str[16];
    snprintf(port_str, sizeof(port_str), "%lld", (long long)port);

    int rc = getaddrinfo(host_cstr, port_str, &hints, &res);
    ax_free(host_cstr);
    if (rc != 0 || !res) {
#ifdef _WIN32
        closesocket((SOCKET)sock);
        ax_net_wsa_cleanup();
#else
        close(sock);
#endif
        return -1;
    }

    if (timeout_ms > 0) {
        /* 非阻塞 connect */
        rc = connect((SOCKET)sock, res->ai_addr, (int)res->ai_addrlen);
#ifdef _WIN32
        if (rc == SOCKET_ERROR && WSAGetLastError() != WSAEWOULDBLOCK) {
#else
        if (rc < 0 && errno != EINPROGRESS) {
#endif
            freeaddrinfo(res);
#ifdef _WIN32
            closesocket((SOCKET)sock);
            ax_net_wsa_cleanup();
#else
            close(sock);
#endif
            return -1;
        }

        if (rc != 0) {
            /* 等待 socket 可写（连接完成） */
            fd_set wfd;
            FD_ZERO(&wfd);
#ifdef _WIN32
            FD_SET((SOCKET)sock, &wfd);
#else
            FD_SET(sock, &wfd);
#endif
            struct timeval tv;
            tv.tv_sec = (long)(timeout_ms / 1000);
            tv.tv_usec = (long)((timeout_ms % 1000) * 1000);

            int sel = select((int)(sock + 1), NULL, &wfd, NULL, &tv);
            if (sel <= 0) {
                freeaddrinfo(res);
#ifdef _WIN32
                closesocket((SOCKET)sock);
                ax_net_wsa_cleanup();
#else
                close(sock);
#endif
                return -1;
            }

            /* 检查连接是否成功 */
            int so_error = 0;
            socklen_t len = (socklen_t)sizeof(so_error);
            getsockopt((SOCKET)sock, SOL_SOCKET, SO_ERROR, (char*)&so_error, &len);
            if (so_error != 0) {
                freeaddrinfo(res);
#ifdef _WIN32
                closesocket((SOCKET)sock);
                ax_net_wsa_cleanup();
#else
                close(sock);
#endif
                return -1;
            }
        }

        /* 恢复阻塞模式 */
        ax_net_set_blocking(sock, 1);
        connected = 1;
    } else {
        /* 阻塞 connect（无超时） */
#ifdef _WIN32
        rc = connect((SOCKET)sock, res->ai_addr, (int)res->ai_addrlen);
        if (rc == SOCKET_ERROR) {
#else
        rc = connect(sock, res->ai_addr, res->ai_addrlen);
        if (rc < 0) {
#endif
            freeaddrinfo(res);
#ifdef _WIN32
            closesocket((SOCKET)sock);
            ax_net_wsa_cleanup();
#else
            close(sock);
#endif
            return -1;
        }
        connected = 1;
    }

    freeaddrinfo(res);

    if (!connected) {
#ifdef _WIN32
        closesocket((SOCKET)sock);
        ax_net_wsa_cleanup();
#else
        close(sock);
#endif
        return -1;
    }

    return sock;
}

/* 发送数据，返回已发送字节数，失败返回 -1（可能返回部分已发送字节数） */
int64_t ax_net_socket_send(int64_t sock, ax_str data) {
    const char* buf = (const char*)ax_str_data(data);
    int64_t total = 0;
    int64_t remaining = ax_str_len(data);

    while (remaining > 0) {
#ifdef _WIN32
        int sent = send((SOCKET)sock, buf + total, (int)remaining, 0);
        if (sent == SOCKET_ERROR) {
            return total > 0 ? total : -1;
        }
        total += sent;
        remaining -= sent;
#else
        ssize_t sent = send(sock, buf + total, (size_t)remaining, 0);
        if (sent < 0) {
            return total > 0 ? total : -1;
        }
        total += sent;
        remaining -= sent;
#endif
    }

    return total;
}

/* 接收数据，返回已接收字节数，失败返回 -1，连接关闭返回 0。
 * 数据通过 ax_alloc 分配，写入 ax_str_data(*out_buf) / ax_str_len(*out_buf)；
 * 调用者使用完毕后需用 ax_free((void*)ax_str_data(*out_buf)) 释放。 */
int64_t ax_net_socket_recv(int64_t sock, ax_str* out_buf, int64_t max_len, int64_t timeout_ms) {
    if (!out_buf || max_len <= 0) return -1;

    /* 释放 out_buf 持有的旧缓冲区（若在 owned 表中），防止反复调用 recv 时
     * 旧 buffer 因 out_buf 被直接覆盖而泄漏。ax_str_free 对字面量/视图为空操作，
     * 且释放后置 out_buf 为空，避免悬垂引用。 */
    ax_str_free(out_buf);

    if (timeout_ms > 0) {
        ax_net_set_timeout(sock, timeout_ms, 0);
    }

    uint8_t* buf = (uint8_t*)ax_alloc(max_len);
    if (!buf) return -1;

#ifdef _WIN32
    int rc = recv((SOCKET)sock, (char*)buf, (int)max_len, 0);
    if (rc == SOCKET_ERROR) {
        ax_free(buf);
        return -1;
    }
    if (rc == 0) {
        ax_free(buf);
        return 0;
    }
#else
    ssize_t rc = recv(sock, buf, (size_t)max_len, 0);
    if (rc < 0) {
        ax_free(buf);
        return -1;
    }
    if (rc == 0) {
        ax_free(buf);
        return 0;
    }
#endif

    ax_str_owned_remember(buf, rc);
    *out_buf = ax_str_make_heap((const uint8_t*)buf, (int64_t)rc);
    return (int64_t)rc;
}

/* 关闭 socket，返回 0 表示成功，非 0 表示失败 */
int64_t ax_net_socket_close(int64_t sock) {
#ifdef _WIN32
    int rc = closesocket((SOCKET)sock);
    ax_net_wsa_cleanup();
    return rc == 0 ? 0 : 1;
#else
    int rc = close(sock);
    return rc == 0 ? 0 : 1;
#endif
}
