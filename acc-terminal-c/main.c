/* main.c - Alpha Command Center Terminal (C), name: acc.
 * Connects to QEMU serial over TCP and forwards typed lines.
 * Usage: acc [host] [port]
 */
#include "acc.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* startup delay in ms, from env ACC_DELAY_MS */
static long startup_delay(void) {
    const char *v = getenv("ACC_DELAY_MS");
    if (!v) return 0;
    return strtol(v, NULL, 10);
}

int main(int argc, char **argv) {
    const char *host = (argc > 1) ? argv[1] : ACC_DEFAULT_HOST;
    const char *port = (argc > 2) ? argv[2] : ACC_DEFAULT_PORT;

    io_print("[alpha command center terminal v" ACC_VERSION "]\n");

    int fd = net_connect(host, port);
    if (fd < 0) {
        io_print("acc: cannot connect to "); io_print(host); io_print(":"); io_print(port); io_print("\n");
        io_print("acc: start QEMU with -serial tcp:127.0.0.1:1235,server\n");
        return 1;
    }

    io_print("[connected to "); io_print(host); io_print(":"); io_print(port); io_print("]\n");
    io_print("[type 'help' for ACC commands; Ctrl+C to quit]\n");

    long delay = startup_delay();
    if (delay > 0) io_msleep(delay);

    /* Send Enter after boot delay to dismiss a paused boot-manager menu
       (ACC_BOOT_ENTER=1), then let the kernel start. */
    if (getenv("ACC_BOOT_ENTER")) {
        net_send(fd, "1\n", 2);   /* select entry 1: AlphaOS Next */
        io_msleep(1500);
        net_send(fd, "\n", 1);
    }

    /* Drain any boot output waiting in the socket. */
    char buf[4096];
    int n = net_recv(fd, buf, sizeof(buf));
    while (n > 0) {
        io_printn(buf, (size_t)n);
        n = net_recv(fd, buf, sizeof(buf));
    }

    input_init();
    char line[1024];
    while (io_read_line(line, sizeof(line))) {
        size_t len = strlen(line);
        if (len == 0) continue;
        line[len] = '\n';
        if (net_send(fd, line, len + 1) < 0) {
            io_print("acc: connection lost\n");
            break;
        }
        /* Read replies for a short window. */
        for (int i = 0; i < 20; i++) {
            int r = net_recv(fd, buf, sizeof(buf));
            if (r > 0) io_printn(buf, (size_t)r);
            else io_msleep(10);
        }
    }

    net_close(fd);
    return 0;
}
