/* sample.c - third-party .alphx app contacting the kernel. */
#include "../alphx.h"
void _start(const ars_api_t *api, char **argv, int argc) {
    api->puts("=== .alphx sample app (non-kernel userspace) ===\n");
    int fd = api->kcmd_open();
    if (fd < 0) { api->puts("kernel channel unavailable\n"); api->exit(1); }
    api->msleep(12000);
    char buf[2048];
    int n = api->kcmd_recv(fd, buf, sizeof(buf));
    while (n > 0) { api->puts(buf); n = api->kcmd_recv(fd, buf, sizeof(buf)); }
    if (argc > 1) {
        unsigned long l = 0; while (argv[1][l]) l++;
        api->kcmd_send(fd, argv[1], l);
    } else {
        api->kcmd_send(fd, "help\n", 5);
    }
    api->msleep(500);
    n = api->kcmd_recv(fd, buf, sizeof(buf));
    while (n > 0) { api->puts(buf); n = api->kcmd_recv(fd, buf, sizeof(buf)); }
    api->kcmd_close(fd);
    api->exit(0);
}
