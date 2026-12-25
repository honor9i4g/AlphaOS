/* AlphaOS GUI1 — lightweight themed C .alphx graphics subsystem.
 *
 * Separate userspace GUI server (ring 3): wallpaper, movable top panel,
 * movable status panel, movable ACC terminal window with title bar and
 * close button, mouse cursor, keyboard/mouse routing, and 256-line
 * scrollback. The main kernel only supplies raw framebuffer/input syscalls.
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
#define SYS_GFX_PRESENT      506
#define SYS_GFX_STATS        507
#define SYS_GFX_MOUSE_INFO   508
#define SYS_GFX_SET_CURSOR   509

#define INPUT_EVENT_KEY      1
#define INPUT_EVENT_MOUSE    2
#define KEY_EVENT_PRESS      1
#define KEY_EVENT_REPEAT     2
#define MOD_SHIFT            1
#define MOD_CONTROL          2
#define MOD_ALT              4
#define MOD_CAPS             8
#define MOUSE_MOTION_X       1
#define MOUSE_MOTION_Y       2
#define MOUSE_BUTTON_LEFT    3

/* Lightweight theme (0x00RRGGBB). */
#define WALL_TOP     0x0B1426u
#define WALL_MID     0x0E1930u
#define WALL_LOW     0x0A1120u
#define PANEL_BG     0x162238u
#define PANEL_ACCENT 0x38BDF8u
#define SURFACE      0x0F172Au
#define TITLE_A      0x1E3A5Fu
#define TITLE_B      0x193150u
#define BORDER       0x38BDF8u
#define BORDER_DIM   0x24507Au
#define TEXT_WHITE   0xE6F1FFu
#define TEXT_CYAN    0x7DD3FCu
#define GREEN        0x60FF60u
#define YELLOW       0xFFE08Au
#define CURSOR_COL   0xF8FAFCu

#define PANEL_H  30u
#define TITLE_H  24u
#define CHAR_W   16u
#define LINE_H   20u
#define WIN_W    900u
#define WIN_H    540u
#define INFO_W   300u
#define INFO_H   96u
#define ROW_W    (WIN_W - 10u)
#define PANEL_W  1280u
#define MAX_COLS 110
#define MAX_ROWS 60
#define LINE_CAP 128
#define HIST_CAP 256
#define BUF_CAP  4096

struct AccFbInfo {
    uint64_t width, height, pitch;
    uint32_t rs, rsh, gs, gsh, bs, bsh;
};
struct InputEvent {
    uint16_t event_type, code;
    int32_t value;
    uint32_t modifiers, reserved;
};
struct GfxMouseInfo {
    uint64_t ready, packets, buttons, irqs;
};
struct GfxStats {
    uint64_t width, height, pitch, fills, blits, presents,
             mouse_packets, mouse_irqs, key_irqs, cursor_x, cursor_y, cursor_visible;
};

static size_t strlen(const char *s);
static void acc_draw_text(const char *text);
static void redraw_screen(void);
static long sys6(long id, long a0, long a1, long a2, long a3, long a4, long a5);

static struct AccFbInfo fb;
static unsigned char rowbuf[ROW_W * LINE_H * 4];
static unsigned char panelbuf[PANEL_W * 16 * 4];
static unsigned char titlebuf[WIN_W * 16 * 4];
static unsigned char infobuf[INFO_W * 16 * 4];
static unsigned char cursor_buf[16 * 16 * 4];
static char live_rows[MAX_ROWS][LINE_CAP];
static char view_rows[MAX_ROWS][LINE_CAP];
static char hist[HIST_CAP][LINE_CAP];
static unsigned int hist_head, hist_count;
static unsigned int cur_row, cur_col, cols, rows;
static int scrolled, authenticated, win_open = 1;
static char line[LINE_CAP];
static unsigned int line_len;
static char out_buf[BUF_CAP];
static long mouse_x = 640, mouse_y = 400;
static unsigned int win_x = 60, win_y = 62, win_w = WIN_W, win_h = WIN_H;
static unsigned int panel_x = 0, panel_y = 0, panel_w = 1280, panel_h = PANEL_H;
static unsigned int info_x = 990, info_y = 64, info_w = INFO_W, info_h = INFO_H;
static int drag_target = 0; /* 0=none, 1=window, 2=panel, 3=info */
static long drag_off_x, drag_off_y;

static const char *const CURSOR_ART[14] = {
    "##.........",
    "###........",
    "#.##.......",
    "#..##......",
    "#...##.....",
    "#....##....",
    "#.....##...",
    "#......##..",
    "#.......##.",
    "#....######",
    "#..###.....",
    "##.##......",
    "#.##.......",
    "..........."
};

static inline long sys6(long id, long a0, long a1, long a2,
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

static void fill_rect(unsigned int x, unsigned int y,
                      unsigned int w, unsigned int h, uint32_t rgb) {
    sys6(SYS_ACC_FB_FILL, (long)x, (long)y, (long)w, (long)h, (long)rgb, 0);
}

static void blit(unsigned int x, unsigned int y,
                 unsigned int w, unsigned int h, const unsigned char *px) {
    sys6(SYS_GFX_PRESENT, (long)px, (long)x, (long)y, (long)w, (long)h, 0);
}

static void put_px(unsigned char *buf, unsigned int stride, unsigned int cap,
                   unsigned int x, unsigned int y, uint32_t rgb) {
    if (x >= stride || y * 16 >= cap) return;
    unsigned int i = (y * stride + x) * 4;
    buf[i]     = (unsigned char)((rgb >> 16) & 0xFF);
    buf[i + 1] = (unsigned char)((rgb >> 8) & 0xFF);
    buf[i + 2] = (unsigned char)(rgb & 0xFF);
    buf[i + 3] = 0xFF;
}

static void glyph_into(unsigned char *buf, unsigned int stride, unsigned int cap,
                       unsigned int ox, unsigned char ch, uint32_t rgb) {
    if (ch < 32 || ch > 126) return;
    const unsigned char *g = &ACC_FONT8X8[(unsigned int)(ch - 32) * 8u];
    for (unsigned int r = 0; r < 8; r++) {
        for (unsigned int c = 0; c < 8; c++) {
            if (!(g[r] & (0x80u >> c))) continue;
            for (unsigned int dy = 0; dy < 2; dy++)
                for (unsigned int dx = 0; dx < 2; dx++)
                    put_px(buf, stride, cap, ox + c * 2 + dx, r * 2 + dy, rgb);
        }
    }
}

static void text_into(unsigned char *buf, unsigned int stride, unsigned int cap,
                      unsigned int ox, const char *text, uint32_t rgb) {
    for (const char *p = text; *p; p++) {
        glyph_into(buf, stride, cap, ox, (unsigned char)*p, rgb);
        ox += CHAR_W;
    }
}

static void draw_text_row(unsigned int row, const char *prompt, const char *text,
                          unsigned int base_x, unsigned int base_y, uint32_t bg) {
    for (unsigned int i = 0; i < ROW_W * LINE_H * 4; i += 4) {
        rowbuf[i]     = (unsigned char)((bg >> 16) & 0xFF);
        rowbuf[i + 1] = (unsigned char)((bg >> 8) & 0xFF);
        rowbuf[i + 2] = (unsigned char)(bg & 0xFF);
        rowbuf[i + 3] = 0xFF;
    }
    unsigned int col = 0;
    if (prompt) {
        for (const char *p = prompt; *p && col < cols; p++, col++)
            glyph_into(rowbuf, ROW_W, sizeof(rowbuf), 8u + col * CHAR_W, (unsigned char)*p, YELLOW);
    }
    if (text) {
        for (const char *p = text; *p && col < cols; p++, col++)
            glyph_into(rowbuf, ROW_W, sizeof(rowbuf), 8u + col * CHAR_W, (unsigned char)*p, GREEN);
    }
    blit(base_x, base_y + row * LINE_H, ROW_W, LINE_H, rowbuf);
}

static void draw_wallpaper(void) {
    unsigned int h = (unsigned int)fb.height, w = (unsigned int)fb.width;
    fill_rect(0, 0, w, h, WALL_TOP);
    fill_rect(0, h / 3, w, h / 3, WALL_MID);
    fill_rect(0, (h * 2) / 3, w, h - (h * 2) / 3, WALL_LOW);
    fill_rect(0, 0, 6, h, BORDER_DIM);
}

static void draw_panel(void) {
    unsigned int pw = panel_w;
    if (panel_x + pw > fb.width) pw = fb.width - panel_x;
    if (pw > PANEL_W) pw = PANEL_W;
    fill_rect(panel_x - 1, panel_y - 1, pw + 2, panel_h + 2, BORDER);
    fill_rect(panel_x, panel_y, pw, panel_h, PANEL_BG);
    fill_rect(panel_x, panel_y + panel_h - 3, pw, 3, PANEL_ACCENT);
    for (unsigned int i = 0; i < PANEL_W * 16 * 4; i += 4) {
        panelbuf[i] = 0x16; panelbuf[i + 1] = 0x22; panelbuf[i + 2] = 0x38; panelbuf[i + 3] = 0xFF;
    }
    text_into(panelbuf, PANEL_W, sizeof(panelbuf), 12u, "AlphaOS GUI1 Desktop", TEXT_WHITE);
    blit(panel_x, panel_y + 4, pw, 16, panelbuf);
}

static void itoa_u64(uint64_t v, char *out) {
    char tmp[24];
    unsigned int n = 0;
    if (v == 0) { out[0] = '0'; out[1] = 0; return; }
    while (v && n < 23) { tmp[n++] = (char)('0' + (v % 10)); v /= 10; }
    for (unsigned int i = 0; i < n; i++) out[i] = tmp[n - 1 - i];
    out[n] = 0;
}

static void info_line(const char *text, unsigned int y, uint32_t color) {
    for (unsigned int i = 0; i < INFO_W * 16 * 4; i += 4) {
        infobuf[i] = 0x0F; infobuf[i + 1] = 0x17; infobuf[i + 2] = 0x2A; infobuf[i + 3] = 0xFF;
    }
    text_into(infobuf, INFO_W, sizeof(infobuf), 8u, text, color);
    blit(info_x, y, INFO_W, 16, infobuf);
}

static void draw_info_panel(void) {
    fill_rect(info_x - 1, info_y - 1, info_w + 2, info_h + 2, BORDER_DIM);
    fill_rect(info_x, info_y, info_w, TITLE_H, TITLE_B);
    fill_rect(info_x, info_y + TITLE_H, info_w, info_h - TITLE_H, SURFACE);
    fill_rect(info_x, info_y + TITLE_H, info_w, 1, BORDER);
    for (unsigned int i = 0; i < INFO_W * 16 * 4; i += 4) {
        infobuf[i] = 0x19; infobuf[i + 1] = 0x31; infobuf[i + 2] = 0x50; infobuf[i + 3] = 0xFF;
    }
    text_into(infobuf, INFO_W, sizeof(infobuf), 8u, "AlphaOS Info", TEXT_WHITE);
    blit(info_x, info_y + 2, INFO_W, 16, infobuf);

    info_line("NTFS root: active", info_y + TITLE_H + 6, TEXT_CYAN);
    info_line(authenticated ? "ACC: authenticated" : "ACC: locked",
              info_y + TITLE_H + 28, TEXT_CYAN);
    struct GfxStats st;
    if (sys6(SYS_GFX_STATS, (long)&st, 0, 0, 0, 0, 0) == 0) {
        char k[24], m[24], msg[64];
        itoa_u64(st.key_irqs, k);
        itoa_u64(st.mouse_irqs, m);
        unsigned int n = 0;
        const char *p = "Key:";
        while (*p && n < 60) msg[n++] = *p++;
        p = k; while (*p && n < 60) msg[n++] = *p++;
        p = " Mouse:"; while (*p && n < 60) msg[n++] = *p++;
        p = m; while (*p && n < 60) msg[n++] = *p++;
        msg[n] = 0;
        info_line(msg, info_y + TITLE_H + 50, TEXT_CYAN);
    }
}

static void draw_cursor(void) {
    long x = mouse_x, y = mouse_y;
    if (x < 0) x = 0;
    if (y < 0) y = 0;
    if (x + 12 > (long)fb.width) x = (long)fb.width - 12;
    if (y + 14 > (long)fb.height) y = (long)fb.height - 14;
    sys6(SYS_GFX_SET_CURSOR, x, y, 1, 0, 0, 0);
    for (unsigned int i = 0; i < sizeof(cursor_buf); i += 4) {
        cursor_buf[i] = 0; cursor_buf[i + 1] = 0; cursor_buf[i + 2] = 0; cursor_buf[i + 3] = 0;
    }
    for (unsigned int r = 0; r < 14; r++) {
        for (unsigned int c = 0; c < 11; c++) {
            if (CURSOR_ART[r][c] != '#') continue;
            unsigned int i = (r * 12 + c) * 4;
            cursor_buf[i] = 0xF8; cursor_buf[i + 1] = 0xFA; cursor_buf[i + 2] = 0xFC;
            cursor_buf[i + 3] = 0xFF;
        }
    }
    blit((unsigned int)x, (unsigned int)y, 12, 14, cursor_buf);
}

static void draw_window(void) {
    if (!win_open) return;
    fill_rect(win_x - 2, win_y - 2, win_w + 4, win_h + 4, BORDER);
    fill_rect(win_x, win_y, win_w, TITLE_H, TITLE_A);
    fill_rect(win_x, win_y + TITLE_H / 2, win_w, TITLE_H - TITLE_H / 2, TITLE_B);
    fill_rect(win_x, win_y + TITLE_H, win_w, win_h - TITLE_H, SURFACE);
    fill_rect(win_x, win_y + TITLE_H, win_w, 1, BORDER_DIM);
    /* Close button on the right of the title bar. */
    fill_rect(win_x + win_w - 26, win_y + 4, 20, 16, 0x7F1D1D);
    for (unsigned int i = 0; i < WIN_W * 16 * 4; i += 4) {
        titlebuf[i] = 0x1E; titlebuf[i + 1] = 0x3A; titlebuf[i + 2] = 0x5F; titlebuf[i + 3] = 0xFF;
    }
    const char *title = authenticated ? "ACC Terminal - authenticated" : "ACC Terminal - locked";
    text_into(titlebuf, WIN_W, sizeof(titlebuf), 10u, title, TEXT_WHITE);
    text_into(titlebuf, WIN_W, sizeof(titlebuf), WIN_W - 24u, "X", TEXT_WHITE);
    blit(win_x, win_y + 2, win_w, 16, titlebuf);
    unsigned int bx = win_x + 5, by = win_y + TITLE_H + 4;
    for (unsigned int r = 0; r < rows; r++)
        draw_text_row(r, 0, live_rows[r], bx, by, SURFACE);
}

static void redraw_screen(void) {
    draw_wallpaper();
    draw_panel();
    draw_info_panel();
    draw_window();
    draw_cursor();
}

static void draw_prompt_row(void) {
    if (cur_row >= rows) return;
    draw_text_row(cur_row, "ACC> ", line_len ? line : "",
                  win_x + 5, win_y + TITLE_H + 4, SURFACE);
    draw_cursor();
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

static void newline(void) {
    hist_push(live_rows[cur_row]);
    cur_col = 0;
    cur_row++;
    if (cur_row >= rows) {
        for (unsigned int r = 0; r + 1 < rows; r++)
            for (unsigned int c = 0; c < LINE_CAP; c++)
                live_rows[r][c] = live_rows[r + 1][c];
        for (unsigned int c = 0; c < LINE_CAP; c++) live_rows[rows - 1][c] = 0;
        cur_row = rows - 1;
        draw_window();
    }
    for (unsigned int c = 0; c < LINE_CAP; c++) live_rows[cur_row][c] = 0;
}

static void ensure_live(void) {
    if (!scrolled) return;
    scrolled = 0;
    for (unsigned int r = 0; r < rows; r++)
        draw_text_row(r, 0, live_rows[r], win_x + 5, win_y + TITLE_H + 4, SURFACE);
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
        draw_text_row(cur_row, 0, live_rows[cur_row],
                      win_x + 5, win_y + TITLE_H + 4, SURFACE);
    }
    draw_cursor();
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
        unsigned int from = rows - 1 - r + (unsigned int)scrolled;
        hist_get(from, view_rows[r]);
        draw_text_row(r, 0, view_rows[r], win_x + 5, win_y + TITLE_H + 4, SURFACE);
    }
    draw_cursor();
}

static const char *aos_cmd_lookup(const char *name) {
    for (unsigned int i = 0; i < AOS_CMD_NAME_COUNT; i++) {
        const char *a = name, *b = AOS_CMD_NAMES[i].name;
        while (*a && *a == *b) { a++; b++; }
        if (*a == 0 && *b == 0) return AOS_CMD_NAMES[i].maps_to;
    }
    return 0;
}

static void run_command(const char *text) {
    unsigned int k = 0;
    while (text[k] && text[k] != ' ' && k < LINE_CAP) k++;
    char key[LINE_CAP];
    for (unsigned int i = 0; i < k; i++) key[i] = text[i];
    key[k] = 0;
    const char *custom = aos_cmd_lookup(key);
    const char *cmdline = text;
    char mapped[BUF_CAP];
    if (custom) {
        if (custom[0] == 0) { acc_draw_text("ERR: ENOTSUP\n"); return; }
        unsigned int n = 0;
        for (const char *p = custom; *p && n + 1 < BUF_CAP; p++) mapped[n++] = *p;
        for (const char *p = text + k; *p && n + 1 < BUF_CAP; p++) mapped[n++] = *p;
        mapped[n] = 0;
        cmdline = mapped;
    }
    long n = sys6(SYS_ACC_COMMAND, (long)cmdline, (long)strlen(cmdline),
                  (long)out_buf, (long)(BUF_CAP - 1), 0, 0);
    if (n > 0) {
        out_buf[n] = 0;
        acc_draw_text(out_buf);
        acc_draw_text("\n");
    }
}

static void enter_line(void) {
    ensure_live();
    newline();
    if (line_len > 0) {
        line[line_len] = 0;
        if (!authenticated) {
            if (sys6(SYS_ACC_AUTH, (long)line, (long)line_len, 0, 0, 0, 0)) {
                authenticated = 1;
                acc_draw_text("ACC authenticated\n");
                redraw_screen();
            } else {
                acc_draw_text("ACC locked: authentication failed\n");
            }
        } else if (line_len >= 5 && line[0] == 'p' && line[1] == 'a' &&
                   line[2] == 's' && line[3] == 's' && line[4] == ' ') {
            acc_draw_text(sys6(SYS_ACC_PASS_CHANGE, (long)line, (long)line_len,
                               0, 0, 0, 0) ? "password changed\n"
                                           : "password change failed: current password incorrect\n");
        } else {
            run_command(line);
        }
        line_len = 0;
        line[0] = 0;
    }
    draw_prompt_row();
}

static void type_char(char ch) {
    if (ch == 8) {
        if (line_len > 0) { line_len--; line[line_len] = 0; draw_prompt_row(); }
        return;
    }
    if (ch == '\n') { enter_line(); return; }
    if (ch < 32 || ch > 126) return;
    ensure_live();
    if (cur_col >= cols) { newline(); draw_prompt_row(); }
    if (line_len + 1 < LINE_CAP) { line[line_len++] = ch; line[line_len] = 0; }
    draw_prompt_row();
}

static void handle_key(const struct InputEvent *ev) {
    unsigned int code = ev->code, mod = ev->modifiers;
    if (mod & (MOD_CONTROL | MOD_ALT)) return;
    int shifted = (mod & MOD_SHIFT) != 0;
    int caps = (mod & MOD_CAPS) != 0;
    if (code == 0x52 || code == 0x51) { scroll_view(code == 0x52); return; }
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
    if (ch) type_char(ch);
}

static int in_rect(long x, long y, unsigned int rx, unsigned int ry,
                   unsigned int rw, unsigned int rh) {
    return x >= (long)rx && x < (long)(rx + rw) && y >= (long)ry && y < (long)(ry + rh);
}

static void handle_mouse(const struct InputEvent *ev) {
    if (ev->code == MOUSE_MOTION_X || ev->code == MOUSE_MOTION_Y) {
        if (ev->code == MOUSE_MOTION_X) {
            mouse_x += ev->value;
            if (mouse_x < 0) mouse_x = 0;
            if (mouse_x >= (long)fb.width) mouse_x = (long)fb.width - 1;
        } else {
            mouse_y += ev->value;
            if (mouse_y < 0) mouse_y = 0;
            if (mouse_y >= (long)fb.height) mouse_y = (long)fb.height - 1;
        }
        if (drag_target == 1) {
            unsigned int nx = (unsigned int)(mouse_x - drag_off_x);
            unsigned int ny = (unsigned int)(mouse_y - drag_off_y);
            if (nx + win_w > fb.width) nx = fb.width - win_w;
            if (ny + win_h > fb.height) ny = fb.height - win_h;
            win_x = nx; win_y = ny;
        } else if (drag_target == 2) {
            unsigned int nx = (unsigned int)(mouse_x - drag_off_x);
            unsigned int ny = (unsigned int)(mouse_y - drag_off_y);
            if (nx + panel_w > fb.width) nx = fb.width - panel_w;
            if (ny + panel_h > fb.height) ny = fb.height - panel_h;
            panel_x = nx; panel_y = ny;
        } else if (drag_target == 3) {
            unsigned int nx = (unsigned int)(mouse_x - drag_off_x);
            unsigned int ny = (unsigned int)(mouse_y - drag_off_y);
            if (nx + info_w > fb.width) nx = fb.width - info_w;
            if (ny + info_h > fb.height) ny = fb.height - info_h;
            info_x = nx; info_y = ny;
        }
        redraw_screen();
    } else if (ev->code == MOUSE_BUTTON_LEFT) {
        if (ev->value) {
            /* Topmost hit-test first: info panel, window, top panel. */
            if (in_rect(mouse_x, mouse_y, info_x, info_y, info_w, TITLE_H)) {
                drag_target = 3; drag_off_x = mouse_x - info_x; drag_off_y = mouse_y - info_y;
            } else if (win_open && in_rect(mouse_x, mouse_y,
                                           win_x + win_w - 26, win_y + 4, 20, 16)) {
                win_open = 0; drag_target = 0; redraw_screen(); return;
            } else if (win_open && in_rect(mouse_x, mouse_y, win_x, win_y, win_w, TITLE_H)) {
                drag_target = 1; drag_off_x = mouse_x - win_x; drag_off_y = mouse_y - win_y;
            } else if (in_rect(mouse_x, mouse_y, panel_x, panel_y, panel_w, panel_h)) {
                drag_target = 2; drag_off_x = mouse_x - panel_x; drag_off_y = mouse_y - panel_y;
            }
        } else {
            drag_target = 0;
        }
        redraw_screen();
    }
}

void _start(void);
void gui1_main(void);
__asm__(
    ".global _start\n"
    "_start:\n"
    "    call gui1_main\n"
    "    mov $0, %rdi\n"
    "    mov $0, %rax\n"
    "    syscall\n"
    "1: pause\n"
    "    jmp 1b\n"
);

void gui1_main(void) {
    if (sys6(SYS_ACC_FB_INFO, (long)&fb, 0, 0, 0, 0, 0) != 0) {
        for (;;) { __asm__ volatile("pause"); }
    }
    panel_w = (unsigned int)fb.width;
    if (panel_w > PANEL_W) panel_w = PANEL_W;
    cols = (win_w - 10 - 8) / CHAR_W;
    rows = (win_h - TITLE_H - 8 - 4) / LINE_H;
    if (cols > MAX_COLS - 1) cols = MAX_COLS - 1;
    if (rows > MAX_ROWS - 1) rows = MAX_ROWS - 1;
    if (cols == 0) cols = 1;
    if (rows == 0) rows = 1;
    if (win_x + win_w > fb.width) win_x = fb.width - win_w;
    if (win_y + win_h > fb.height) win_y = fb.height - win_h;
    if (info_x + info_w > fb.width) info_x = fb.width - info_w;
    if (info_y + info_h > fb.height) info_y = fb.height - info_h;
    mouse_x = (long)(fb.width / 2);
    mouse_y = (long)(fb.height / 2);

    redraw_screen();
    newline();
    acc_draw_text("=== AlphaOS GUI1 Desktop ===\n");
    acc_draw_text("Loading ACC - starting services...\n");
    acc_draw_text("ACC locked: send 'auth <token>' to unlock.\n");
    draw_prompt_row();

    for (;;) {
        struct InputEvent ev;
        if (sys6(SYS_KINPUT_POLL, (long)&ev, 0, 0, 0, 0, 0) == 0) {
            __asm__ volatile("pause");
            continue;
        }
        if (ev.event_type == INPUT_EVENT_KEY &&
            (ev.value == KEY_EVENT_PRESS || ev.value == KEY_EVENT_REPEAT)) {
            handle_key(&ev);
        } else if (ev.event_type == INPUT_EVENT_MOUSE) {
            handle_mouse(&ev);
        }
    }
}

static size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}
