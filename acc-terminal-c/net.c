/* net.c - minimal TCP client for the ACC terminal (Winsock/POSIX). */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include "acc.h"
#include <string.h>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
typedef intptr_t acc_sock;
#define ACC_INVALID (-1)
static int net_ready = 0;
#else
#include <sys/socket.h>
#include <netdb.h>
#include <unistd.h>
#include <errno.h>
typedef int acc_sock;
#define ACC_INVALID (-1)
#endif

int net_connect(const char *host, const char *port) {
#ifdef _WIN32
    WSADATA wsa;
    if (!net_ready) {
        if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return -1;
        net_ready = 1;
    }
    struct addrinfo hints, *res = NULL;
    ZeroMemory(&hints, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host, port, &hints, &res) != 0) return -1;
    SOCKET s = socket(res->ai_family, res->ai_socktype, res->ai_protocol);
    if (s == INVALID_SOCKET) { freeaddrinfo(res); return -1; }
    if (connect(s, res->ai_addr, (int)res->ai_addrlen) == SOCKET_ERROR) {
        closesocket(s); freeaddrinfo(res); return -1;
    }
    freeaddrinfo(res);
    return (int)s;
#else
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host, port, &hints, &res) != 0) return -1;
    int s = socket(res->ai_family, res->ai_socktype, res->ai_protocol);
    if (s < 0) { freeaddrinfo(res); return -1; }
    if (connect(s, res->ai_addr, res->ai_addrlen) < 0) { close(s); freeaddrinfo(res); return -1; }
    freeaddrinfo(res);
    return s;
#endif
}

int net_send(acc_sock fd, const char *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
#ifdef _WIN32
        int n = send((SOCKET)fd, buf + sent, (int)(len - sent), 0);
        if (n <= 0) return -1;
#else
        ssize_t n = send(fd, buf + sent, len - sent, 0);
        if (n <= 0) return -1;
#endif
        sent += (size_t)n;
    }
    return 0;
}

int net_recv(acc_sock fd, char *buf, size_t cap) {
    if (cap == 0) return 0;
#ifdef _WIN32
    u_long mode = 1;
    ioctlsocket((SOCKET)fd, FIONBIO, &mode);
    int n = recv((SOCKET)fd, buf, (int)(cap - 1), 0);
#else
    int n = (int)recv(fd, buf, cap - 1, MSG_DONTWAIT);
#endif
    if (n <= 0) return 0;
    buf[n] = '\0';
    return n;
}

void net_close(acc_sock fd) {
#ifdef _WIN32
    closesocket((SOCKET)fd);
    if (net_ready) { WSACleanup(); net_ready = 0; }
#else
    close(fd);
#endif
}
