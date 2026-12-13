#ifndef ACC_H
#define ACC_H

#include <stdint.h>
#include <stddef.h>

/* acc.h - shared declarations for the Alpha Command Center terminal. */

#define ACC_VERSION "0.1.0"
#define ACC_DEFAULT_HOST "172.27.192.1"
#define ACC_DEFAULT_PORT "1235"

/* net.c: TCP client */
int  net_connect(const char *host, const char *port);
int  net_send(int fd, const char *buf, size_t len);
int  net_recv(int fd, char *buf, size_t cap);
void net_close(int fd);

/* io.c: terminal input/output */
void io_print(const char *s);
void io_printn(const char *s, size_t n);
int  io_read_line(char *buf, size_t cap);
void io_msleep(long ms);

/* input.c: line editing helpers */
void input_init(void);
void input_push(char c, char *buf, size_t cap, size_t *len);
void input_backspace(char *buf, size_t *len);

#endif
