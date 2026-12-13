/* aect.c - Alpha Emergency Command Terminal as an .alphx app. */
#include "../alphx.h"
void _start(const ars_api_t *api, char **argv, int argc) {
    (void)argv; (void)argc;
    api->puts("[AECT - Alpha Emergency Command Terminal (.alphx)]\n");
    int fd = api->kcmd_open();
    if (fd < 0) { api->puts("aect: kernel channel unavailable\n"); api->exit(1); }
    api->msleep(12000);
    char buf[2048];
    int n = api->kcmd_recv(fd, buf, sizeof(buf));
    while (n > 0) { api->puts(buf); n = api->kcmd_recv(fd, buf, sizeof(buf)); }
    api->puts("aect> ");
    char line[512];
    while (api->read_line(line, sizeof(line))) {
        unsigned long len = 0; while (line[len] && len < sizeof(line)) len++;
        if (len == 0) { api->puts("aect> "); continue; }
        line[len] = '\n';
        api->kcmd_send(fd, line, len + 1);
        api->msleep(300);
        n = api->kcmd_recv(fd, buf, sizeof(buf));
        while (n > 0) { api->puts(buf); n = api->kcmd_recv(fd, buf, sizeof(buf)); }
        api->puts("aect> ");
    }
    api->kcmd_close(fd);
    api->exit(0);
}
