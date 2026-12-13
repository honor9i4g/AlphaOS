/* io.c - terminal I/O and timing helpers. */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include "acc.h"
#include <stdio.h>

#ifdef _WIN32
#include <windows.h>
#include <conio.h>
#else
#include <time.h>
#endif

void io_print(const char *s) {
    fputs(s, stdout);
    fflush(stdout);
}

void io_printn(const char *s, size_t n) {
    if (n) fwrite(s, 1, n, stdout);
    fflush(stdout);
}

void io_msleep(long ms) {
#ifdef _WIN32
    Sleep((DWORD)ms);
#else
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (ms % 1000) * 1000000L;
    while (nanosleep(&ts, &ts) == -1) { }
#endif
}

/* Portable line read from stdin. Returns 1 on a line, 0 on EOF. */
int io_read_line(char *buf, size_t cap) {
    if (cap == 0) return 0;
    size_t len = 0;
    int c;
    while ((c = getchar()) != EOF) {
        if (c == '\n') break;
        if (c == '\r') continue;
        if (len + 1 < cap) buf[len++] = (char)c;
    }
    buf[len] = '\0';
    return (c != EOF || len > 0) ? 1 : 0;
}
