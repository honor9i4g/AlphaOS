#ifndef ALPHX_H
#define ALPHX_H

/* alphx.h - Alpha Executable (.alphx) app format for AlphaOS (non-kernel OS).
 *
 * .alphx is NOT an ELF file and NOT a kernel module. It is a flat userspace
 * app format loaded by `ars` (Alpha Runtime Service). Apps talk to the kernel
 * through the runtime API `kcmd` channel; terminals (acc/aect) are .alphx
 * apps too.
 *
 * Format layout:
 *   [alphx_header]
 *   [raw code+data blob: `size` bytes, loaded at `base`, entry at `entry`]
 */
#include <stdint.h>

#define ALPHX_MAGIC   "ALPHX\0\0\0"   /* 8 bytes */
#define ALPHX_VERSION 1u
#define ALPHX_BASE    0x400000ul

typedef struct {
    uint8_t  magic[8];
    uint32_t version;
    uint32_t flags;
    uint64_t base;         /* load vaddr */
    uint64_t entry;        /* entry point vaddr */
    uint64_t size;         /* blob size */
    uint64_t bss_size;     /* extra zeroed bytes */
    uint32_t reserved[4];
} alphx_header_t;

/* Kernel command channel: apps call kcmd to talk to the kernel. */
typedef struct {
    uint64_t version;
    void (*putc)(char);
    void (*puts)(const char*);
    void (*exit)(int);
    uint64_t (*ticks)(void);
    int  (*kcmd_open)(void);
    int  (*kcmd_send)(int fd, const char *buf, unsigned long len);
    int  (*kcmd_recv)(int fd, char *buf, unsigned long cap);
    void (*kcmd_close)(int fd);
    void (*msleep)(long ms);
    int  (*read_line)(char *buf, unsigned long cap);
} ars_api_t;

typedef void (*alphx_entry_t)(const ars_api_t*, char**, int);

#endif
