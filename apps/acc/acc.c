/* AlphaOS ACC terminal — freestanding C .alphx userspace app.
 *
 * This app owns the entire ACC UI: font, framebuffer layout, prompt, line
 * editing, wrapping, scrolling, Up/Down scrollback, and keyboard decoding.
 * The kernel provides only hardware/FS services via syscalls and draws no
 * text or graphics of its own.
 */
#include <stdint.h>
#include <stddef.h>
#include "font.h"
#include "cmdnames.h"

#define SYS_EXIT             0
#define SYS_KINPUT_POLL      457
#define SYS_ACC_FB_INFO      500
#define SYS_ACC_FB_FILL      501
#define SYS_ACC_FB_BLIT      502
#define SYS_ACC_AUTH         503
#define SYS_ACC_PASS_CHANGE  504
#define SYS_ACC_COMMAND      505

#define INPUT_EVENT_KEY      1
#define KEY_EVENT_PRESS      1
#define KEY_EVENT_REPEAT     2
#define MOD_SHIFT            1
#define MOD_CONTROL          2
#define MOD_ALT              4
#define MOD_CAPS             8

#define BG       0x10141Cu
#define GREEN    0x60FF60u
#define YELLOW   0xFFFF80u
#define ACC_X    24u
#define ACC_Y    28u
#define LINE_H   20u
#define CHAR_W   16u
#define MAX_COLS 120
#define MAX_ROWS 48
#define LINE_CAP 128
#define HIST_CAP 256
#define BUF_CAP  4096

static size_t strlen(const char *s);
static void acc_draw_text(const char *text);
static long sys6(long id, long a0, long a1, long a2, long a3, long a4, long a5);

static const char *aos_cmd_lookup(const char *name) {
    for (unsigned int i = 0; i < AOS_CMD_NAME_COUNT; i++) {
        const char *candidate = AOS_CMD_NAMES[i].name;
        const char *a = name;
        const char *b = candidate;
        while (*a && *a == *b) { a++; b++; }
        if (*a == 0 && *b == 0) return AOS_CMD_NAMES[i].maps_to;
    }
    return 0;
}

/* Returns 1 if the line used a custom AlphaOS command name. */
static int aos_cmd_run(const char *line, char *out) {
    unsigned int k = 0;
    while (line[k] && line[k] != ' ' && k < LINE_CAP) k++;
    char key[LINE_CAP];
    for (unsigned int i = 0; i < k; i++) key[i] = line[i];
    key[k] = 0;
    const char *mapped = aos_cmd_lookup(key);
    if (!mapped) return 0;
    if (mapped[0] == 0) {
        acc_draw_text("ERR: ENOTSUP\n");
        return 1;
    }
    char cmdline[BUF_CAP];
    unsigned int n = 0;
    for (const char *p = mapped; *p && n + 1 < BUF_CAP; p++) cmdline[n++] = *p;
    const char *rest = line + k;
    for (const char *p = rest; *p && n + 1 < BUF_CAP; p++) cmdline[n++] = *p;
    cmdline[n] = 0;
    long outlen = sys6(SYS_ACC_COMMAND, (long)cmdline, (long)n,
                       (long)out, (long)(BUF_CAP - 1), 0, 0);
    if (outlen > 0) {
        out[outlen] = 0;
        acc_draw_text(out);
        acc_draw_text("\n");
    }
    return 1;
}

struct AccFbInfo {
    uint64_t width, height, pitch;
    uint32_t rs, rsh, gs, gsh, bs, bsh;
};

struct InputEvent {
    uint16_t event_type, code;
    int32_t value;
    uint32_t modifiers, reserved;
};

static __attribute__((noinline)) long sys6(long id, long a0, long a1, long a2,
                                           long a3, long a4, long a5) {
    register long r10 __asm__("r10") = a3;
    register long r8 __asm__("r8") = a4;
    register long r9 __asm__("r9") = a5;
    long ret;
    __asm__ volatile(
        "syscall"
        : "=a"(ret)
        : "a"(id), "D"(a0), "S"(a1), "d"(a2), "r"(r10), "r"(r8), "r"(r9)
        : "rcx", "r11", "memory"
    );
    return ret;
}

static struct AccFbInfo fb;
static unsigned int cols, rows;
static unsigned char line_pixels[1280 * LINE_H * 4];
static char live_rows[MAX_ROWS][LINE_CAP];
static char view_rows[MAX_ROWS][LINE_CAP];
static char hist[HIST_CAP][LINE_CAP];
static unsigned int hist_head, hist_count;
static unsigned int cur_row, cur_col;
static int scrolled;
static char line[LINE_CAP];
static unsigned int line_len;
static int authenticated;
static char out_buf[BUF_CAP];

static void fill_rect(unsigned int x, unsigned int y,
                      unsigned int w, unsigned int h, uint32_t rgb) {
    sys6(SYS_ACC_FB_FILL, (long)x, (long)y, (long)w, (long)h, (long)rgb, 0);
}

static void blit(unsigned int x, unsigned int y,
                 unsigned int w, unsigned int h, const unsigned char *pixels) {
    sys6(SYS_ACC_FB_BLIT, (long)pixels, (long)x, (long)y, (long)w, (long)h, 0);
}

static void put_pixel(unsigned int x, unsigned int y, uint32_t rgb) {
    unsigned int i = (y * (unsigned int)fb.width + x) * 4;
    if (i + 3 >= sizeof(line_pixels)) return;
    line_pixels[i]     = (unsigned char)((rgb >> 16) & 0xFF);
    line_pixels[i + 1] = (unsigned char)((rgb >> 8) & 0xFF);
    line_pixels[i + 2] = (unsigned char)(rgb & 0xFF);
    line_pixels[i + 3] = 0xFF;
}

static void draw_glyph(unsigned int col, unsigned char ch, uint32_t rgb) {
    if (ch < 32 || ch > 126) return;
    const unsigned char *g = &ACC_FONT8X8[(unsigned int)(ch - 32) * 8u];
    unsigned int ox = ACC_X + col * CHAR_W;
    for (unsigned int r = 0; r < 8; r++) {
        for (unsigned int c = 0; c < 8; c++) {
            if (!(g[r] & (0x80u >> c))) continue;
            for (unsigned int dy = 0; dy < 2; dy++) {
                for (unsigned int dx = 0; dx < 2; dx++) {
                    put_pixel(ox + c * 2 + dx, r * 2 + dy, rgb);
                }
            }
        }
    }
}

static void draw_row(unsigned int row, const char *prompt, const char *text) {
    unsigned int y0 = ACC_Y + row * LINE_H;
    unsigned int w = (unsigned int)fb.width;
    if (w > 1280) w = 1280;
    for (unsigned int i = 0; i < w * LINE_H * 4; i += 4) {
        line_pixels[i]     = 0x10;
        line_pixels[i + 1] = 0x14;
        line_pixels[i + 2] = 0x1C;
        line_pixels[i + 3] = 0xFF;
    }
    unsigned int col = 0;
    if (prompt) {
        for (const char *p = prompt; *p && col < cols; p++, col++) {
            draw_glyph(col, (unsigned char)*p, YELLOW);
        }
    }
    if (text) {
        for (const char *p = text; *p && col < cols; p++, col++) {
            draw_glyph(col, (unsigned char)*p, GREEN);
        }
    }
    blit(0, y0, w, 16, line_pixels);
}

static void draw_prompt_row(void) {
    if (cur_row >= rows) return;
    if (!authenticated || line_len == 0) {
        draw_row(cur_row, "ACC> ", "");
    } else {
        draw_row(cur_row, "ACC> ", line);
    }
}

static void clear_row(unsigned int row) {
    if (row >= rows) return;
    fill_rect(0, ACC_Y + row * LINE_H, (unsigned int)fb.width, LINE_H, BG);
}

static void hist_push(char *s) {
    unsigned int n = 0;
    while (s[n] && n < LINE_CAP - 1) n++;
    s[n] = 0;
    for (unsigned int i = 0; i < n; i++) hist[hist_head][i] = s[i];
    for (unsigned int i = n; i < LINE_CAP; i++) hist[hist_head][i] = 0;
    hist_head = (hist_head + 1) % HIST_CAP;
    if (hist_count < HIST_CAP) hist_count++;
}

static void hist_get(unsigned int from_newest, char *out) {
    out[0] = 0;
    if (from_newest >= hist_count) return;
    unsigned int idx = (hist_head + HIST_CAP - 1 - from_newest) % HIST_CAP;
    for (unsigned int i = 0; i < LINE_CAP; i++) out[i] = hist[idx][i];
    out[LINE_CAP - 1] = 0;
}

static void screen_scroll_up(void) {
    for (unsigned int r = 0; r + 1 < rows; r++) {
        for (unsigned int c = 0; c < LINE_CAP; c++) live_rows[r][c] = live_rows[r + 1][c];
    }
    for (unsigned int c = 0; c < LINE_CAP; c++) live_rows[rows - 1][c] = 0;
    for (unsigned int r = 0; r < rows; r++) draw_row(r, 0, live_rows[r]);
}

static void newline(void) {
    hist_push(live_rows[cur_row]);
    cur_col = 0;
    cur_row++;
    if (cur_row >= rows) {
        screen_scroll_up();
        cur_row = rows - 1;
    }
    clear_row(cur_row);
}

static void ensure_live(void) {
    if (!scrolled) return;
    scrolled = 0;
    for (unsigned int r = 0; r < rows; r++) draw_row(r, 0, live_rows[r]);
}

static void acc_draw_text(const char *text) {
    ensure_live();
    for (const char *p = text; *p; p++) {
        char c = *p;
        if (c == '\n' || c == '\r') {
            if (c == '\n') newline();
            else cur_col = 0;
            continue;
        }
        if (c < 32 || c > 126) continue;
        if (cur_col >= cols) newline();
        live_rows[cur_row][cur_col] = c;
        live_rows[cur_row][cur_col + 1] = 0;
        cur_col++;
        draw_row(cur_row, 0, live_rows[cur_row]);
    }
}

static void scroll_view(int up) {
    if (up) {
        if ((unsigned int)scrolled + 1 >= hist_count || (unsigned int)scrolled + 1 >= rows) return;
        scrolled++;
    } else {
        if (scrolled == 0) return;
        scrolled--;
    }
    for (unsigned int r = 0; r < rows; r++) {
        unsigned int from_newest = rows - 1 - r + (unsigned int)scrolled;
        hist_get(from_newest, view_rows[r]);
        draw_row(r, 0, view_rows[r]);
    }
}

void _start(void);
void acc_main(void);

__asm__(
    ".global _start\n"
    "_start:\n"
    "    call acc_main\n"
    "    mov $0, %rdi\n"
    "    mov $" "0" ", %rax\n"
    "    syscall\n"
    "1: pause\n"
    "    jmp 1b\n"
);

void acc_main(void) {
    if (sys6(SYS_ACC_FB_INFO, (long)&fb, 0, 0, 0, 0, 0) != 0) {
        for (;;) { __asm__ volatile("pause"); }
    }
    cols = (unsigned int)((fb.width - ACC_X - 16) / CHAR_W);
    rows = (unsigned int)((fb.height - ACC_Y - 18) / LINE_H);
    if (cols > MAX_COLS - 1) cols = MAX_COLS - 1;
    if (rows > MAX_ROWS - 1) rows = MAX_ROWS - 1;
    if (cols == 0) cols = 1;
    if (rows == 0) rows = 1;

    fill_rect(0, 0, (unsigned int)fb.width, (unsigned int)fb.height, BG);
    for (unsigned int y = 4; y < 12; y++)
        fill_rect(16, y, (unsigned int)fb.width - 32, 1, 0x205020u);
    for (unsigned int y = 18; y < 20; y++)
        fill_rect(16, y, (unsigned int)fb.width - 32, 1, 0x40C040u);

    newline(); /* leave a blank top line */
    acc_draw_text("=== AlphaOS ACC Terminal ===\n");
    acc_draw_text("Loading ACC - starting services...\n");
    acc_draw_text("ACC locked: send 'auth <token>' to unlock.\n");
    draw_prompt_row();

    for (;;) {
        struct InputEvent ev;
        if (sys6(SYS_KINPUT_POLL, (long)&ev, 0, 0, 0, 0, 0) == 0) {
            __asm__ volatile("pause");
            continue;
        }
        if (ev.event_type != INPUT_EVENT_KEY) continue;
        if (ev.value != KEY_EVENT_PRESS && ev.value != KEY_EVENT_REPEAT) continue;

        unsigned int code = ev.code;
        unsigned int mod = ev.modifiers;
        int shifted = (mod & MOD_SHIFT) != 0;
        int caps = (mod & MOD_CAPS) != 0;
        if (mod & (MOD_CONTROL | MOD_ALT)) continue;

        if (code == 0x52 || code == 0x51) { /* Up / Down scrollback */
            scroll_view(code == 0x52);
            continue;
        }
        if (code >= 0x3A && code <= 0x45) { /* F1..F12 */
            if (!authenticated) continue;
            static const char *const fkeys[12] = {
                "help", "dir", "wipe", "svc", "tasks", "probe",
                "freespace", "pass", "meminfo", "update", "aliases", "sysinfo"
            };
            const char *cmd = fkeys[code - 0x3A];
            ensure_live();
            newline();
            long n = sys6(SYS_ACC_COMMAND, (long)cmd, (long)strlen(cmd),
                          (long)out_buf, (long)(BUF_CAP - 1), 0, 0);
            if (n > 0) {
                out_buf[n] = 0;
                acc_draw_text(out_buf);
                acc_draw_text("\n");
            }
            draw_prompt_row();
            continue;
        }

        char ch = 0;
        if (code >= 0x04 && code <= 0x1D) {
            ch = (char)('a' + (code - 0x04));
            if (shifted ^ caps) ch = (char)(ch - 'a' + 'A');
        } else if (code >= 0x1E && code <= 0x27) {
            static const char plain[] = "1234567890";
            static const char upper[] = "!@#$%^&*()";
            ch = shifted ? upper[code - 0x1E] : plain[code - 0x1E];
        } else {
            switch (code) {
            case 0x28: ch = '\n'; break;
            case 0x2A: ch = 8; break;
            case 0x2C: ch = ' '; break;
            case 0x2D: ch = shifted ? '_' : '-'; break;
            case 0x2E: ch = shifted ? '+' : '='; break;
            case 0x2F: ch = shifted ? '{' : '['; break;
            case 0x30: ch = shifted ? '}' : ']'; break;
            case 0x31: ch = shifted ? '|' : '\\'; break;
            case 0x33: ch = shifted ? ':' : ';'; break;
            case 0x34: ch = shifted ? '"' : '\''; break;
            case 0x35: ch = shifted ? '~' : '`'; break;
            case 0x36: ch = shifted ? '<' : ','; break;
            case 0x37: ch = shifted ? '>' : '.'; break;
            case 0x38: ch = shifted ? '?' : '/'; break;
            default: break;
            }
        }
        if (!ch) continue;

        if (ch == 8) {
            if (line_len > 0) {
                line_len--;
                line[line_len] = 0;
                ensure_live();
                draw_prompt_row();
            }
            continue;
        }
        if (ch == '\n') {
            ensure_live();
            newline();
            if (line_len > 0) {
                line[line_len] = 0;
                if (!authenticated) {
                    if (sys6(SYS_ACC_AUTH, (long)line, (long)line_len,
                             0, 0, 0, 0)) {
                        authenticated = 1;
                        acc_draw_text("ACC authenticated\n");
                    } else {
                        acc_draw_text("ACC locked: authentication failed\n");
                    }
                } else if (line_len >= 5 && line[0] == 'p' && line[1] == 'a' &&
                           line[2] == 's' && line[3] == 's' && line[4] == ' ') {
                    acc_draw_text(sys6(SYS_ACC_PASS_CHANGE, (long)line, (long)line_len,
                                       0, 0, 0, 0) ? "password changed\n"
                                                   : "password change failed: current password incorrect\n");
                } else if (!aos_cmd_run(line, out_buf)) {
                    long n = sys6(SYS_ACC_COMMAND, (long)line, (long)line_len,
                                  (long)out_buf, (long)(BUF_CAP - 1), 0, 0);
                    if (n > 0) {
                        out_buf[n] = 0;
                        acc_draw_text(out_buf);
                        acc_draw_text("\n");
                    }
                }
                line_len = 0;
                line[0] = 0;
            }
            draw_prompt_row();
            continue;
        }
        if (ch < 32 || ch > 126) continue;
        ensure_live();
        if (cur_col >= cols) {
            newline();
            draw_prompt_row();
        }
        if (line_len + 1 < LINE_CAP) {
            line[line_len++] = ch;
            line[line_len] = 0;
        }
        draw_prompt_row();
    }
}

static size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}
