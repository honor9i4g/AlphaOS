/* input.c - line-editing state helpers for the ACC terminal. */
#include "acc.h"

void input_init(void) {
    /* no state needed in this minimal implementation */
}

void input_push(char c, char *buf, size_t cap, size_t *len) {
    if (*len + 1 < cap) {
        buf[*len] = c;
        (*len)++;
        buf[*len] = '\0';
    }
}

void input_backspace(char *buf, size_t *len) {
    if (*len > 0) {
        (*len)--;
        buf[*len] = '\0';
    }
}
