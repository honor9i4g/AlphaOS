/* template.c - copy this to apps/<yourname>.c to make a new .alphx app.
 *
 * Rules for third-party apps:
 *   1. Include "../alphx.h"
 *   2. Define `void _start(const ars_api_t *api, char **argv, int argc)`
 *   3. Use only the `api` functions (no libc, no direct syscalls).
 *   4. To talk to the kernel, use api->kcmd_open/send/recv/close.
 *   5. Call api->exit(code) when done (or return).
 */
#include "../alphx.h"

void _start(const ars_api_t *api, char **argv, int argc) {
    api->puts("=== my .alphx app ===\n");
    if (argc > 1) {
        api->puts("arg: ");
        api->puts(argv[1]);
        api->putc('\n');
    }
    api->exit(0);
}
