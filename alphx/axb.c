/* axb.c - Alpha eXecutable Builder.
 *
 * Builds a .alphx app from C source. This is a BUILD-TIME tool only.
 * It is NOT the runtime — `ars` runs the resulting .alphx app.
 *
 * Usage: axb <source.c> <output.alphx>
 *
 * Steps: gcc (-nostdlib, flat, fixed vaddr) -> objcopy -O binary
 *        -> write .alphx header + flat blob.
 */
#define _POSIX_C_SOURCE 200809L
#include "alphx.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define VADDR "0x400000"

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "axb: Alpha eXecutable Builder\n");
        fprintf(stderr, "usage: axb <source.c> <output.alphx>\n");
        return 1;
    }
    const char *src = argv[1], *out = argv[2];

    char elf[512], bin[512], cmd[1024];
    snprintf(elf, sizeof(elf), "/tmp/axb_%ld.elf", (long)getpid());
    snprintf(bin, sizeof(bin), "/tmp/axb_%ld.bin", (long)getpid());

    /* 1. compile C source to a flat-address ELF (temporary) */
    snprintf(cmd, sizeof(cmd),
             "gcc -ffreestanding -nostdlib -static -Os -Wl,--build-id=none "
             "-Wl,-Ttext=%s -Wl,-e,_start -o %s %s", VADDR, elf, src);
    if (system(cmd) != 0) { fprintf(stderr, "axb: compile failed\n"); return 1; }

    /* 2. ELF -> flat binary */
    snprintf(cmd, sizeof(cmd), "objcopy -O binary %s %s", elf, bin);
    if (system(cmd) != 0) { fprintf(stderr, "axb: objcopy failed\n"); remove(elf); return 1; }
    remove(elf);

    /* 3. read flat blob */
    FILE *f = fopen(bin, "rb");
    if (!f) { perror("axb: open bin"); return 1; }
    fseek(f, 0, SEEK_END); long size = ftell(f); fseek(f, 0, SEEK_SET);
    uint8_t *blob = malloc(size ? size : 1);
    if (fread(blob, 1, size, f) != (size_t)size) { fclose(f); free(blob); remove(bin); return 1; }
    fclose(f); remove(bin);

    /* 4. write .alphx (header + blob) */
    alphx_header_t h;
    memset(&h, 0, sizeof(h));
    memcpy(h.magic, ALPHX_MAGIC, 8);
    h.version = ALPHX_VERSION;
    h.base = ALPHX_BASE;
    h.entry = strtoull(VADDR, NULL, 0);
    h.size = (uint64_t)size;

    FILE *o = fopen(out, "wb");
    if (!o) { perror("axb: open output"); free(blob); return 1; }
    fwrite(&h, sizeof(h), 1, o);
    fwrite(blob, 1, size, o);
    fclose(o); free(blob);

    printf("axb: built %s from %s (entry=0x%s, %ld bytes)\n", out, src, VADDR + 2, size);
    return 0;
}
