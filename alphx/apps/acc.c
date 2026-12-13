/* acc.c - Alpha Command Center terminal as an .alphx app. */
#include "../alphx.h"
void _start(const ars_api_t *api, char **argv, int argc) {
    (void)argv; (void)argc;
    api->puts("[Alpha Command Center terminal (.alphx app)]\n");
    int fd = api->kcmd_open();
    if (fd < 0) { api->puts("acc: kernel channel unavailable\n"); api->exit(1); }
    api->puts("[acc connected to kernel command channel]\n");
    api->msleep(12000);
    char buf[4096];
    int n = api->kcmd_recv(fd, buf, sizeof(buf));
    while (n > 0) { api->puts(buf); n = api->kcmd_recv(fd, buf, sizeof(buf)); }
    api->puts("acc> ");
    char line[1024];
    while (api->read_line(line, sizeof(line))) {
        unsigned long len = 0; while (line[len] && len < sizeof(line)) len++;
        if (len == 0) { api->puts("acc> "); continue; }
        line[len] = '\n';
        if (api->kcmd_send(fd, line, len + 1) < 0) { api->puts("acc: channel lost\n"); break; }
        for (int i = 0; i < 20; i++) {
            int r = api->kcmd_recv(fd, buf, sizeof(buf));
            if (r > 0) api->puts(buf); else api->msleep(10);
        }
        api->puts("acc> ");
    }
    api->kcmd_close(fd);
    api->exit(0);
}
