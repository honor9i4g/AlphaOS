/* AlphaOS GUI1 — lightweight themed C .alphx desktop subsystem.
 *
 * Separate userspace GUI server (ring 3); the kernel has no graphics logic.
 * Provides: movable top taskbar with Start menu, clock, running-apps quitable
 * menu, movable/minimizable ACC terminal, File Manager, and Task Manager.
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
#define SYS_KGET_UPTIME      491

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

#define WALL_TOP     0x0B1426u
#define WALL_MID     0x0E1930u
#define WALL_LOW     0x0A1120u
#define PANEL_BG     0x162238u
#define PANEL_BTN    0x1E3A5Fu
#define PANEL_BTN_HI 0x25608F
#define PANEL_ACCENT 0x38BDF8u
#define SURFACE      0x0F172Au
#define TITLE_A      0x1E3A5Fu
#define TITLE_B      0x193150u
#define BORDER       0x38BDF8u
#define BORDER_DIM   0x24507Au
#define CLOSE_BG     0x7F1D1Du
#define MIN_BG       0x1D4ED8u
#define MENU_BG      0x152238u
#define TEXT_WHITE   0xE6F1FFu
#define TEXT_CYAN    0x7DD3FCu
#define GREEN        0x60FF60u
#define YELLOW       0xFFE08Au
#define CURSOR_COL   0xF8FAFCu

#define PANEL_H  30u
#define TITLE_H  24u
#define CHAR_W   16u
#define LINE_H   20u
#define ROW_W    880u
#define PANEL_W  1280u
#define MENU_W   260u
#define MAX_COLS 105
#define MAX_ROWS 60
#define LINE_CAP 128
#define HIST_CAP 256
#define BUF_CAP  4096
#define APP_COUNT 3
#define APP_ACC 0
#define APP_FILES 1
#define APP_TASKS 2
#define SW 1280u
#define SH 800u
#define MOUSE_SCALE 2
#define MENU_NONE 0
#define MENU_START 1
#define MENU_APPS 2

struct AccFbInfo {
    uint64_t width, height, pitch;
    uint32_t rs, rsh, gs, gsh, bs, bsh;
};
struct InputEvent {
    uint16_t event_type, code;
    int32_t value;
    uint32_t modifiers, reserved;
};
struct GfxStats {
    uint64_t width, height, pitch, fills, blits, presents,
             mouse_packets, mouse_irqs, key_irqs, cursor_x, cursor_y, cursor_visible;
};
struct AppWin {
    unsigned int x, y, w, h;
    unsigned int sx, sy, sw, sh; /* saved geometry before maximize */
    int open, minimized, maximized;
};

static size_t strlen(const char *s);
static void acc_draw_text(const char *text);
static void redraw_screen(void);
static long sys6(long id, long a0, long a1, long a2, long a3, long a4, long a5);

static struct AccFbInfo fb;
/* Software double buffer: all drawing happens here, dirty rect is presented
 * once per event — no flicker, no cursor trails. */
static unsigned char screen[SW * SH * 4];
static unsigned int dirty_x0 = SW, dirty_y0 = SH, dirty_x1 = 0, dirty_y1 = 0;
static int cursor_on = 0;
static long cursor_px = -1, cursor_py = -1;
static unsigned char rowbuf[ROW_W * LINE_H * 4];
static unsigned char panelbuf[PANEL_W * 16 * 4];
static unsigned char titlebuf[1280 * 16 * 4];
static unsigned char menubuf[MENU_W * 16 * 4];
static unsigned char btnbuf[64 * 16 * 4];
static unsigned char cursor_buf[16 * 16 * 4];
static char live_rows[MAX_ROWS][LINE_CAP];
static char view_rows[MAX_ROWS][LINE_CAP];
static char hist[HIST_CAP][LINE_CAP];
static unsigned int hist_head, hist_count;
static unsigned int cur_row, cur_col, cols, rows;
static int scrolled, authenticated;
static char line[LINE_CAP];
static unsigned int line_len;
static char out_buf[BUF_CAP];
static char fm_line[LINE_CAP];
static char fm_path[64] = "/";
static long mouse_x = 640, mouse_y = 400;
static struct AppWin apps[APP_COUNT] = {
    { 60, 62, 900, 540, 60, 62, 900, 540, 1, 0, 0 },
    { 140, 90, 700, 420, 140, 90, 700, 420, 0, 0, 0 },
    { 260, 110, 560, 280, 260, 110, 560, 280, 0, 0, 0 },
};
static const char *const app_names[APP_COUNT] = { "ACC", "Files", "Tasks" };
static const char *const app_titles[APP_COUNT] = {
    "ACC Terminal", "File Manager", "Task Manager"
};
static unsigned int panel_x = 0, panel_y = 0, panel_w = 1280, panel_h = PANEL_H;
static int drag_target = 0; /* 0=none, 1..3=app window, 10=panel */
static long drag_off_x, drag_off_y;
static int open_menu = MENU_NONE;

static const char *const CURSOR_ART[14] = {
    "##.........", "###........", "#.##.......", "#..##......",
    "#...##.....", "#....##....", "#.....##...", "#......##..",
    "#.......##.", "#....######", "#..###.....", "##.##......",
    "#.##.......", "..........."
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

static void mark_dirty(unsigned int x, unsigned int y,
                       unsigned int w, unsigned int h) {
    unsigned int x1 = x + w, y1 = y + h;
    if (x1 > SW) x1 = SW;
    if (y1 > SH) y1 = SH;
    if (x < dirty_x0) dirty_x0 = x;
    if (y < dirty_y0) dirty_y0 = y;
    if (x1 > dirty_x1) dirty_x1 = x1;
    if (y1 > dirty_y1) dirty_y1 = y1;
}

static void present_rect(unsigned int x, unsigned int y,
                         unsigned int w, unsigned int h, const unsigned char *px) {
    if (w == 0 || h == 0) return;
    sys6(SYS_GFX_PRESENT, (long)px, (long)x, (long)y, (long)w, (long)h, 0);
}

/* Present dirty desktop region plus the software cursor overlay. */
static void present_changes(void) {
    if (cursor_on && cursor_px >= 0) {
        unsigned int cx = (unsigned int)cursor_px, cy = (unsigned int)cursor_py;
        for (unsigned int r = 0; r < 14; r++)
            for (unsigned int c = 0; c < 12; c++) {
                unsigned int si = ((cy + r) * SW + (cx + c)) * 4;
                unsigned int ci = (r * 12 + c) * 4;
                cursor_buf[ci] = screen[si]; cursor_buf[ci + 1] = screen[si + 1];
                cursor_buf[ci + 2] = screen[si + 2]; cursor_buf[ci + 3] = 0xFF;
            }
        present_rect(cx, cy, 12, 14, cursor_buf);
    }
    if (dirty_x1 > dirty_x0 && dirty_y1 > dirty_y0) {
        /* Present full-width dirty row bands: source stride == blit width (SW),
         * so the kernel's row stride always matches the software buffer. */
        unsigned int y = dirty_y0, h = dirty_y1 - y;
        present_rect(0, y, SW, h, &screen[y * SW * 4]);
        dirty_x0 = SW; dirty_y0 = SH; dirty_x1 = 0; dirty_y1 = 0;
    }
    long x = mouse_x, y = mouse_y;
    if (x < 0) x = 0;
    if (y < 0) y = 0;
    if (x + 12 > (long)fb.width) x = (long)fb.width - 12;
    if (y + 14 > (long)fb.height) y = (long)fb.height - 14;
    sys6(SYS_GFX_SET_CURSOR, x, y, 1, 0, 0, 0);
    cursor_px = x; cursor_py = y; cursor_on = 1;
    present_rect((unsigned int)x, (unsigned int)y, 12, 14, cursor_buf);
}

static void fill_rect(unsigned int x, unsigned int y,
                      unsigned int w, unsigned int h, uint32_t rgb) {
    if (x >= SW || y >= SH) return;
    if (x + w > SW) w = SW - x;
    if (y + h > SH) h = SH - y;
    for (unsigned int py = y; py < y + h; py++)
        for (unsigned int px = x; px < x + w; px++) {
            unsigned int i = (py * SW + px) * 4;
            screen[i] = (unsigned char)((rgb >> 16) & 0xFF);
            screen[i + 1] = (unsigned char)((rgb >> 8) & 0xFF);
            screen[i + 2] = (unsigned char)(rgb & 0xFF);
            screen[i + 3] = 0xFF;
        }
    mark_dirty(x, y, w, h);
}
static void blit(unsigned int x, unsigned int y,
                 unsigned int w, unsigned int h, const unsigned char *px) {
    if (x >= SW || y >= SH) return;
    if (x + w > SW) w = SW - x;
    if (y + h > SH) h = SH - y;
    for (unsigned int row = 0; row < h; row++)
        for (unsigned int col = 0; col < w; col++) {
            unsigned int si = ((y + row) * SW + (x + col)) * 4;
            unsigned int pi = (row * w + col) * 4;
            screen[si] = px[pi]; screen[si + 1] = px[pi + 1];
            screen[si + 2] = px[pi + 2]; screen[si + 3] = 0xFF;
        }
    mark_dirty(x, y, w, h);
}
static void put_px(unsigned char *buf, unsigned int stride, unsigned int cap,
                   unsigned int x, unsigned int y, uint32_t rgb) {
    if (x >= stride || y * 16 >= cap) return;
    unsigned int i = (y * stride + x) * 4;
    buf[i] = (unsigned char)((rgb >> 16) & 0xFF);
    buf[i + 1] = (unsigned char)((rgb >> 8) & 0xFF);
    buf[i + 2] = (unsigned char)(rgb & 0xFF);
    buf[i + 3] = 0xFF;
}
static void glyph_into(unsigned char *buf, unsigned int stride, unsigned int cap,
                       unsigned int ox, unsigned char ch, uint32_t rgb) {
    if (ch < 32 || ch > 126) return;
    const unsigned char *g = &ACC_FONT8X8[(unsigned int)(ch - 32) * 8u];
    for (unsigned int r = 0; r < 8; r++)
        for (unsigned int c = 0; c < 8; c++) {
            if (!(g[r] & (0x80u >> c))) continue;
            for (unsigned int dy = 0; dy < 2; dy++)
                for (unsigned int dx = 0; dx < 2; dx++)
                    put_px(buf, stride, cap, ox + c * 2 + dx, r * 2 + dy, rgb);
        }
}
static void text_into(unsigned char *buf, unsigned int stride, unsigned int cap,
                      unsigned int ox, const char *text, uint32_t rgb) {
    for (const char *p = text; *p; p++) {
        glyph_into(buf, stride, cap, ox, (unsigned char)*p, rgb);
        ox += CHAR_W;
    }
}
static void itoa_u64(uint64_t v, char *out) {
    char tmp[24]; unsigned int n = 0;
    if (v == 0) { out[0] = '0'; out[1] = 0; return; }
    while (v && n < 23) { tmp[n++] = (char)('0' + (v % 10)); v /= 10; }
    for (unsigned int i = 0; i < n; i++) out[i] = tmp[n - 1 - i];
    out[n] = 0;
}
static void strcat_s(char *dst, unsigned int cap, const char *src) {
    unsigned int n = strlen(dst);
    for (const char *p = src; *p && n + 1 < cap; p++) dst[n++] = *p;
    dst[n] = 0;
}

/* ---- Taskbar --------------------------------------------------------- */
static unsigned int taskbar_button_x(unsigned int index) {
    return panel_x + 8u + index * 84u;
}

static void draw_taskbar(void) {
    unsigned int pw = panel_w;
    if (panel_x + pw > fb.width) pw = fb.width - panel_x;
    if (pw > PANEL_W) pw = PANEL_W;
    fill_rect(panel_x - 1, panel_y - 1, pw + 2, panel_h + 2, BORDER);
    fill_rect(panel_x, panel_y, pw, panel_h, PANEL_BG);
    fill_rect(panel_x, panel_y, pw, 3, PANEL_ACCENT);
    for (unsigned int i = 0; i < PANEL_W * 16 * 4; i += 4) {
        panelbuf[i] = 0x16; panelbuf[i + 1] = 0x22; panelbuf[i + 2] = 0x38; panelbuf[i + 3] = 0xFF;
    }
    /* Start button + app buttons + running-apps menu button. */
    fill_rect(taskbar_button_x(0), panel_y + 4, 76, 20, PANEL_BTN_HI);
    text_into(panelbuf, PANEL_W, sizeof(panelbuf), 12u, "Start", TEXT_WHITE);
    for (unsigned int a = 0; a < APP_COUNT; a++) {
        unsigned int bx = taskbar_button_x(a + 1);
        fill_rect(bx, panel_y + 4, 76, 20,
                  (apps[a].open && !apps[a].minimized) ? PANEL_BTN_HI : PANEL_BTN);
        text_into(panelbuf, PANEL_W, sizeof(panelbuf), bx - panel_x + 8u,
                  app_names[a], TEXT_WHITE);
    }
    unsigned int menu_bx = taskbar_button_x(4);
    fill_rect(menu_bx, panel_y + 4, 76, 20, PANEL_BTN);
    text_into(panelbuf, PANEL_W, sizeof(panelbuf), menu_bx - panel_x + 8u, "Apps", TEXT_WHITE);
    /* Uptime clock on the right. */
    uint64_t up_ms = sys6(SYS_KGET_UPTIME, 0, 0, 0, 0, 0, 0);
    uint64_t mins = (up_ms / 60000u) % 60u;
    uint64_t hrs = (up_ms / 3600000u) % 24u;
    char h[12], m[12], clock[32] = "UP ";
    itoa_u64(hrs, h); itoa_u64(mins, m);
    if (h[1] == 0) { char tmp[2] = {'0', h[0]}; h[0] = tmp[0]; h[1] = tmp[1]; h[2] = 0; }
    if (m[1] == 0) { char tmp[2] = {'0', m[0]}; m[0] = tmp[0]; m[1] = tmp[1]; m[2] = 0; }
    strcat_s(clock, sizeof(clock), h);
    strcat_s(clock, sizeof(clock), ":");
    strcat_s(clock, sizeof(clock), m);
    unsigned int cx = panel_x + pw - (strlen(clock) * CHAR_W + 16u);
    text_into(panelbuf, PANEL_W, sizeof(panelbuf), cx - panel_x, clock, TEXT_CYAN);
    blit(panel_x, panel_y + 4, PANEL_W, 16, panelbuf);
}

/* ---- Menus ----------------------------------------------------------- */
static void draw_menu(void) {
    if (open_menu == MENU_NONE) return;
    unsigned int mx = panel_x + 8u, mh;
    if (open_menu == MENU_START) mh = 150u; else mh = 130u;
    unsigned int my = (panel_y > mh + 8u) ? (panel_y - mh - 4u) : (panel_y + panel_h + 4u);
    fill_rect(mx - 1, my - 1, MENU_W + 2, mh + 2, BORDER);
    fill_rect(mx, my, MENU_W, mh, MENU_BG);
    fill_rect(mx, my, MENU_W, 24, TITLE_A);
    for (unsigned int i = 0; i < MENU_W * 16 * 4; i += 4) {
        menubuf[i] = 0x1E; menubuf[i + 1] = 0x3A; menubuf[i + 2] = 0x5F; menubuf[i + 3] = 0xFF;
    }
    text_into(menubuf, MENU_W, sizeof(menubuf), 8u,
              open_menu == MENU_START ? "AlphaOS Start" : "Running Apps", TEXT_WHITE);
    blit(mx, my + 2, MENU_W, 16, menubuf);
    static const char *const start_items[5] = {
        "1 ACC Terminal", "2 File Manager", "3 Task Manager", "4 Lock ACC", "5 Shutdown"
    };
    for (unsigned int i = 0; i < MENU_W * 16 * 4; i += 4) {
        menubuf[i] = 0x15; menubuf[i + 1] = 0x22; menubuf[i + 2] = 0x38; menubuf[i + 3] = 0xFF;
    }
    if (open_menu == MENU_START) {
        for (unsigned int i = 0; i < 5; i++) {
            unsigned int y = my + 28u + i * 24u;
            fill_rect(mx + 4, y - 2, MENU_W - 8, 20, PANEL_BG);
            for (unsigned int j = 0; j < MENU_W * 16 * 4; j += 4) {
                menubuf[j] = 0x16; menubuf[j + 1] = 0x22; menubuf[j + 2] = 0x38; menubuf[j + 3] = 0xFF;
            }
            text_into(menubuf, MENU_W, sizeof(menubuf), 12u, start_items[i], TEXT_CYAN);
            blit(mx, y, MENU_W, 16, menubuf);
        }
    } else {
        for (unsigned int a = 0; a < APP_COUNT; a++) {
            unsigned int y = my + 28u + a * 24u;
            fill_rect(mx + 4, y - 2, MENU_W - 8, 20, PANEL_BG);
            for (unsigned int j = 0; j < MENU_W * 16 * 4; j += 4) {
                menubuf[j] = 0x16; menubuf[j + 1] = 0x22; menubuf[j + 2] = 0x38; menubuf[j + 3] = 0xFF;
            }
            char entry[64] = "";
            strcat_s(entry, sizeof(entry), app_names[a]);
            strcat_s(entry, sizeof(entry), apps[a].open ?
                (apps[a].minimized ? " [bg] " : " [run]") : " [off]");
            text_into(menubuf, MENU_W, sizeof(menubuf), 12u, entry, TEXT_CYAN);
            blit(mx, y, MENU_W, 16, menubuf);
            fill_rect(mx + MENU_W - 60, y - 2, 52, 20, CLOSE_BG);
            for (unsigned int j = 0; j < 52 * 16 * 4; j += 4) {
                btnbuf[j] = 0x7F; btnbuf[j + 1] = 0x1D; btnbuf[j + 2] = 0x1D; btnbuf[j + 3] = 0xFF;
            }
            text_into(btnbuf, 52, sizeof(btnbuf), 2u,
                      apps[a].open ? "Quit" : "Open", TEXT_WHITE);
            blit(mx + MENU_W - 58, y, 52, 16, btnbuf);
        }
    }
}

/* ---- Window frame / contents ---------------------------------------- */
static void draw_window_frame(int app) {
    struct AppWin *w = &apps[app];
    if (!w->open || w->minimized) return;
    fill_rect(w->x - 2, w->y - 2, w->w + 4, w->h + 4, BORDER);
    fill_rect(w->x, w->y, w->w, TITLE_H, TITLE_A);
    fill_rect(w->x, w->y + TITLE_H / 2, w->w, TITLE_H - TITLE_H / 2, TITLE_B);
    fill_rect(w->x, w->y + TITLE_H, w->w, w->h - TITLE_H, SURFACE);
    fill_rect(w->x, w->y + TITLE_H, w->w, 1, BORDER_DIM);
    fill_rect(w->x + w->w - 68, w->y + 4, 20, 16, MIN_BG);
    fill_rect(w->x + w->w - 46, w->y + 4, 20, 16, PANEL_BTN_HI);
    fill_rect(w->x + w->w - 24, w->y + 4, 20, 16, CLOSE_BG);
    for (unsigned int i = 0; i < w->w * 16 * 4; i += 4) {
        titlebuf[i] = 0x1E; titlebuf[i + 1] = 0x3A; titlebuf[i + 2] = 0x5F; titlebuf[i + 3] = 0xFF;
    }
    const char *title = app_titles[app];
    if (app == APP_ACC) {
        title = authenticated ? "ACC Terminal - authenticated" : "ACC Terminal - locked";
    }
    text_into(titlebuf, w->w, sizeof(titlebuf), 10u, title, TEXT_WHITE);
    text_into(titlebuf, w->w, sizeof(titlebuf), w->w - 63u, "_", TEXT_WHITE);
    /* Square resize icon centered in the middle button. */
    unsigned int sx = w->w - 40u;
    for (unsigned int i = 0; i < 10; i++) {
        put_px(titlebuf, w->w, sizeof(titlebuf), sx + i, 5, TEXT_WHITE);
        put_px(titlebuf, w->w, sizeof(titlebuf), sx + i, 14, TEXT_WHITE);
        put_px(titlebuf, w->w, sizeof(titlebuf), sx, 5 + i, TEXT_WHITE);
        put_px(titlebuf, w->w, sizeof(titlebuf), sx + 9, 5 + i, TEXT_WHITE);
    }
    text_into(titlebuf, w->w, sizeof(titlebuf), w->w - 20u, "X", TEXT_WHITE);
    blit(w->x, w->y + 2, w->w, 16, titlebuf);
}

static void draw_text_row(unsigned int row, const char *prompt, const char *text,
                          unsigned int base_x, unsigned int base_y, uint32_t bg) {
    for (unsigned int i = 0; i < ROW_W * LINE_H * 4; i += 4) {
        rowbuf[i] = (unsigned char)((bg >> 16) & 0xFF);
        rowbuf[i + 1] = (unsigned char)((bg >> 8) & 0xFF);
        rowbuf[i + 2] = (unsigned char)(bg & 0xFF);
        rowbuf[i + 3] = 0xFF;
    }
    unsigned int col = 0;
    if (prompt)
        for (const char *p = prompt; *p && col < cols; p++, col++)
            glyph_into(rowbuf, ROW_W, sizeof(rowbuf), 8u + col * CHAR_W, (unsigned char)*p, YELLOW);
    if (text)
        for (const char *p = text; *p && col < cols; p++, col++)
            glyph_into(rowbuf, ROW_W, sizeof(rowbuf), 8u + col * CHAR_W, (unsigned char)*p, GREEN);
    blit(base_x, base_y + row * LINE_H, ROW_W, LINE_H, rowbuf);
}

static void draw_acc_contents(void) {
    struct AppWin *w = &apps[APP_ACC];
    unsigned int bx = w->x + 5, by = w->y + TITLE_H + 4;
    for (unsigned int r = 0; r < rows; r++)
        draw_text_row(r, 0, live_rows[r], bx, by, SURFACE);
}

static void simple_row(const char *text, unsigned int x, unsigned int y,
                       unsigned int w, uint32_t color) {
    if (w > ROW_W) w = ROW_W;
    for (unsigned int i = 0; i < w * LINE_H * 4; i += 4) {
        rowbuf[i] = 0x0F; rowbuf[i + 1] = 0x17; rowbuf[i + 2] = 0x2A; rowbuf[i + 3] = 0xFF;
    }
    text_into(rowbuf, w, w * LINE_H * 4, 8u, text, color);
    blit(x, y, w, LINE_H, rowbuf);
}

static void draw_files_contents(void) {
    struct AppWin *w = &apps[APP_FILES];
    unsigned int bx = w->x + 5, by = w->y + TITLE_H + 4;
    unsigned int bw = w->w - 10;
    char cmd[128] = "dir ";
    strcat_s(cmd, sizeof(cmd), fm_path);
    long n = sys6(SYS_ACC_COMMAND, (long)cmd, (long)strlen(cmd),
                  (long)out_buf, (long)(BUF_CAP - 1), 0, 0);
    if (n <= 0) out_buf[0] = 0; else out_buf[n] = 0;
    char path_line[96] = "Path: ";
    strcat_s(path_line, sizeof(path_line), fm_path);
    simple_row(path_line, bx, by, bw, TEXT_CYAN);
    unsigned int row = 1;
    const char *p = out_buf;
    while (*p && row < 14) {
        const char *end = p;
        while (*end && *end != '\n') end++;
        char tmp[128];
        unsigned int len = 0;
        while (p < end && len < 120) tmp[len++] = *p++;
        tmp[len] = 0;
        if (*p == '\n') p++;
        if (len) { simple_row(tmp, bx, by + row * LINE_H, bw, TEXT_CYAN); row++; }
    }
    char fm_prompt[140] = "FM> ";
    strcat_s(fm_prompt, sizeof(fm_prompt), fm_line);
    simple_row(fm_prompt, bx, by + 15 * LINE_H, bw, YELLOW);
    simple_row("write <path> <text> | mkdir <path> | rm <path> | cd <path>",
               bx, by + 17 * LINE_H, bw, GREEN);
    simple_row("sys=System32  win=/Windows/System32  lnx=/linux",
               bx, by + 19 * LINE_H, bw, TEXT_CYAN);
    simple_row("browse only: Windows/Linux apps need their own OS/ABI",
               bx, by + 20 * LINE_H, bw, TEXT_CYAN);
}

static void draw_tasks_contents(void) {
    struct AppWin *w = &apps[APP_TASKS];
    unsigned int bx = w->x + 5, by = w->y + TITLE_H + 4;
    unsigned int bw = w->w - 10;
    simple_row("Background / quitable apps:", bx, by, bw, TEXT_CYAN);
    for (unsigned int a = 0; a < APP_COUNT; a++) {
        char entry[96] = "";
        strcat_s(entry, sizeof(entry), app_names[a]);
        strcat_s(entry, sizeof(entry), apps[a].open ?
            (apps[a].minimized ? " - background [Quit]" : " - running [Quit]") : " - stopped [Open]");
        simple_row(entry, bx, by + (a + 2) * LINE_H, bw,
                   apps[a].open ? GREEN : TEXT_CYAN);
    }
    struct GfxStats st;
    if (sys6(SYS_GFX_STATS, (long)&st, 0, 0, 0, 0, 0) == 0) {
        char k[16], m[16], s[64] = "Key IRQs:";
        itoa_u64(st.key_irqs, k); strcat_s(s, sizeof(s), k);
        strcat_s(s, sizeof(s), " Mouse IRQs:");
        itoa_u64(st.mouse_irqs, m); strcat_s(s, sizeof(s), m);
        simple_row(s, bx, by + 6 * LINE_H, bw, TEXT_CYAN);
    }
}

static void draw_cursor(void) {
    /* Cursor overlay is rendered in present_changes() from cursor_buf. */
    for (unsigned int i = 0; i < sizeof(cursor_buf); i += 4) {
        cursor_buf[i] = 0; cursor_buf[i + 1] = 0; cursor_buf[i + 2] = 0; cursor_buf[i + 3] = 0;
    }
    for (unsigned int r = 0; r < 14; r++)
        for (unsigned int c = 0; c < 11; c++) {
            if (CURSOR_ART[r][c] != '#') continue;
            unsigned int i = (r * 12 + c) * 4;
            cursor_buf[i] = 0xF8; cursor_buf[i + 1] = 0xFA; cursor_buf[i + 2] = 0xFC; cursor_buf[i + 3] = 0xFF;
        }
}

static void redraw_screen(void) {
    cols = (apps[APP_ACC].w - 10 - 8) / CHAR_W;
    rows = (apps[APP_ACC].h - TITLE_H - 8 - 4) / LINE_H;
    if (cols > ROW_W / CHAR_W - 1) cols = ROW_W / CHAR_W - 1;
    if (rows > MAX_ROWS - 1) rows = MAX_ROWS - 1;
    if (cols == 0) cols = 1;
    if (rows == 0) rows = 1;
    unsigned int h = (unsigned int)fb.height, w = (unsigned int)fb.width;
    fill_rect(0, 0, w, h, WALL_TOP);
    fill_rect(0, h / 3, w, h / 3, WALL_MID);
    fill_rect(0, (h * 2) / 3, w, h - (h * 2) / 3, WALL_LOW);
    fill_rect(0, 0, 6, h, BORDER_DIM);
    draw_taskbar();
    for (int a = 0; a < APP_COUNT; a++) {
        if (!apps[a].open || apps[a].minimized) continue;
        draw_window_frame(a);
        if (a == APP_ACC) draw_acc_contents();
        else if (a == APP_FILES) draw_files_contents();
        else draw_tasks_contents();
    }
    draw_menu();
    draw_cursor();
}

/* ---- ACC terminal engine -------------------------------------------- */
static void draw_prompt_row(void) {
    struct AppWin *w = &apps[APP_ACC];
    if (cur_row >= rows) return;
    draw_text_row(cur_row, "ACC> ", line_len ? line : "",
                  w->x + 5, w->y + TITLE_H + 4, SURFACE);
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
        draw_acc_contents();
    }
    for (unsigned int c = 0; c < LINE_CAP; c++) live_rows[cur_row][c] = 0;
}
static void ensure_live(void) {
    if (!scrolled) return;
    scrolled = 0;
    struct AppWin *w = &apps[APP_ACC];
    for (unsigned int r = 0; r < rows; r++)
        draw_text_row(r, 0, live_rows[r], w->x + 5, w->y + TITLE_H + 4, SURFACE);
}
static void acc_draw_text(const char *text) {
    ensure_live();
    struct AppWin *w = &apps[APP_ACC];
    unsigned int bx = w->x + 5, by = w->y + TITLE_H + 4;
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
        draw_text_row(cur_row, 0, live_rows[cur_row], bx, by, SURFACE);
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
    struct AppWin *w = &apps[APP_ACC];
    for (unsigned int r = 0; r < rows; r++) {
        hist_get(rows - 1 - r + (unsigned int)scrolled, view_rows[r]);
        draw_text_row(r, 0, view_rows[r], w->x + 5, w->y + TITLE_H + 4, SURFACE);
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
static long exec_command(const char *cmdline, char *out) {
    unsigned int k = 0;
    while (cmdline[k] && cmdline[k] != ' ' && k < LINE_CAP) k++;
    char key[LINE_CAP];
    for (unsigned int i = 0; i < k; i++) key[i] = cmdline[i];
    key[k] = 0;
    const char *custom = aos_cmd_lookup(key);
    const char *cmd = cmdline;
    char mapped[BUF_CAP];
    if (custom) {
        if (custom[0] == 0) return -1;
        unsigned int n = 0;
        for (const char *p = custom; *p && n + 1 < BUF_CAP; p++) mapped[n++] = *p;
        for (const char *p = cmdline + k; *p && n + 1 < BUF_CAP; p++) mapped[n++] = *p;
        mapped[n] = 0;
        cmd = mapped;
    }
    return sys6(SYS_ACC_COMMAND, (long)cmd, (long)strlen(cmd),
                (long)out, (long)(BUF_CAP - 1), 0, 0);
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
            } else acc_draw_text("ACC locked: authentication failed\n");
        } else if (line_len >= 5 && line[0] == 'p' && line[1] == 'a' &&
                   line[2] == 's' && line[3] == 's' && line[4] == ' ') {
            acc_draw_text(sys6(SYS_ACC_PASS_CHANGE, (long)line, (long)line_len,
                               0, 0, 0, 0) ? "password changed\n"
                                           : "password change failed: current password incorrect\n");
        } else {
            long n = exec_command(line, out_buf);
            if (n == -1) acc_draw_text("ERR: ENOTSUP\n");
            else if (n > 0) { out_buf[n] = 0; acc_draw_text(out_buf); acc_draw_text("\n"); }
        }
        line_len = 0; line[0] = 0;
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
    /* File Manager gets keyboard focus when its window is open and ACC is minimized/closed. */
    int to_files = apps[APP_FILES].open && !apps[APP_FILES].minimized &&
                   (!apps[APP_ACC].open || apps[APP_ACC].minimized);
    if (code == 0x52 || code == 0x51) {
        if (to_files) { unsigned int n = 0; while (fm_line[n]) n++;
            if (code == 0x52 && n >= 14) { fm_line[n - 14] = 0; redraw_screen(); }
            else if (code == 0x51) { fm_line[0] = 0; redraw_screen(); }
        } else scroll_view(code == 0x52);
        return;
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
    if (!ch) return;
    if (to_files) {
        unsigned int n = strlen(fm_line);
        if (ch == 8) { if (n) { fm_line[n - 1] = 0; redraw_screen(); } }
        else if (ch == '\n') {
            if (n) {
                fm_line[n] = 0;
                if (fm_line[0] == 'c' && fm_line[1] == 'd' && fm_line[2] == ' ') {
                    unsigned int l = strlen(fm_line + 3);
                    if (l < 60) { fm_path[0] = 0; strcat_s(fm_path, sizeof(fm_path), fm_line + 3); }
                } else if (fm_line[0] == 's' && fm_line[1] == 'y' && fm_line[2] == 's') {
                    fm_path[0] = 0;
                    strcat_s(fm_path, sizeof(fm_path), "/msd/alphaOS/Root/System32");
                } else if (fm_line[0] == 'w' && fm_line[1] == 'i' && fm_line[2] == 'n') {
                    fm_path[0] = 0;
                    strcat_s(fm_path, sizeof(fm_path), "/Windows/System32");
                } else if (fm_line[0] == 'l' && fm_line[1] == 'n' && fm_line[2] == 'x') {
                    fm_path[0] = 0;
                    strcat_s(fm_path, sizeof(fm_path), "/linux");
                } else {
                    long r = exec_command(fm_line, out_buf);
                    if (r == -1) {
                        char msg[80] = "ERR: ENOTSUP";
                        sys6(SYS_ACC_COMMAND, (long)msg, (long)strlen(msg),
                             (long)out_buf, (long)(BUF_CAP - 1), 0, 0);
                    }
                }
                fm_line[0] = 0;
            }
            redraw_screen();
        } else if (ch >= 32 && ch <= 126 && n + 1 < LINE_CAP) {
            fm_line[n] = ch; fm_line[n + 1] = 0;
            struct AppWin *w = &apps[APP_FILES];
            char prompt[140] = "FM> ";
            strcat_s(prompt, sizeof(prompt), fm_line);
            simple_row(prompt, w->x + 5,
                       w->y + TITLE_H + 4 + 15 * LINE_H, w->w - 10, YELLOW);
            draw_cursor();
        }
        return;
    }
    type_char(ch);
}

static int in_rect(long x, long y, unsigned int rx, unsigned int ry,
                   unsigned int rw, unsigned int rh) {
    return x >= (long)rx && x < (long)(rx + rw) && y >= (long)ry && y < (long)(ry + rh);
}

static void handle_mouse(const struct InputEvent *ev) {
    if (ev->code == MOUSE_MOTION_X || ev->code == MOUSE_MOTION_Y) {
        if (ev->code == MOUSE_MOTION_X) {
            mouse_x += ev->value * MOUSE_SCALE;
            if (mouse_x < 0) mouse_x = 0;
            if (mouse_x >= (long)fb.width) mouse_x = (long)fb.width - 1;
        } else {
            mouse_y += ev->value * MOUSE_SCALE;
            if (mouse_y < 0) mouse_y = 0;
            if (mouse_y >= (long)fb.height) mouse_y = (long)fb.height - 1;
        }
        if (drag_target >= 1 && drag_target <= APP_COUNT) {
            struct AppWin *w = &apps[drag_target - 1];
            unsigned int nx = (unsigned int)(mouse_x - drag_off_x);
            unsigned int ny = (unsigned int)(mouse_y - drag_off_y);
            if (nx + w->w > fb.width) nx = fb.width - w->w;
            if (ny + w->h > fb.height) ny = fb.height - w->h;
            w->x = nx; w->y = ny;
            redraw_screen();
        } else if (drag_target == 10) {
            unsigned int nx = (unsigned int)(mouse_x - drag_off_x);
            unsigned int ny = (unsigned int)(mouse_y - drag_off_y);
            if (nx + panel_w > fb.width) nx = fb.width - panel_w;
            if (ny + panel_h > fb.height) ny = fb.height - panel_h;
            panel_x = nx; panel_y = ny;
            redraw_screen();
        }
        /* Plain cursor movement: only the 12x14 overlay changes in
         * present_changes() — no desktop redraw, no tearing. */
    } else if (ev->code == MOUSE_BUTTON_LEFT) {
        if (ev->value) {
            /* Start / Apps menu items first. */
            unsigned int mx = panel_x + 8u;
            unsigned int mh = open_menu == MENU_START ? 150u : 130u;
            unsigned int my = (panel_y > mh + 8u) ? (panel_y - mh - 4u) : (panel_y + panel_h + 4u);
            if (open_menu == MENU_START && in_rect(mouse_x, mouse_y, mx, my, MENU_W, 150u)) {
                unsigned int idx = (unsigned int)(mouse_y - my - 28u) / 24u;
                if (idx < 5) {
                    if (idx == 0) { apps[APP_ACC].open = 1; apps[APP_ACC].minimized = 0; }
                    else if (idx == 1) { apps[APP_FILES].open = 1; apps[APP_FILES].minimized = 0; }
                    else if (idx == 2) { apps[APP_TASKS].open = 1; apps[APP_TASKS].minimized = 0; }
                    else if (idx == 3) authenticated = 0;
                    else {
                        char cmd[32] = "shutdown";
                        sys6(SYS_ACC_COMMAND, (long)cmd, 8, (long)out_buf, 64, 0, 0);
                    }
                    open_menu = MENU_NONE;
                }
                redraw_screen(); return;
            }
            if (open_menu == MENU_APPS && in_rect(mouse_x, mouse_y, mx, my, MENU_W, 130u)) {
                unsigned int idx = (unsigned int)(mouse_y - my - 28u) / 24u;
                if (idx < APP_COUNT) {
                    if (apps[idx].open) apps[idx].open = 0;
                    else { apps[idx].open = 1; apps[idx].minimized = 0; }
                    open_menu = MENU_NONE;
                    redraw_screen(); return;
                }
            }
            /* Window buttons (topmost first: Tasks, Files, ACC). */
            for (int a = APP_COUNT - 1; a >= 0; a--) {
                struct AppWin *w = &apps[a];
                if (!w->open || w->minimized) continue;
                if (in_rect(mouse_x, mouse_y, w->x + w->w - 24, w->y + 4, 20, 16)) {
                    w->open = 0; open_menu = MENU_NONE; redraw_screen(); return;
                }
                if (in_rect(mouse_x, mouse_y, w->x + w->w - 46, w->y + 4, 20, 16)) {
                    if (!w->maximized) {
                        w->sx = w->x; w->sy = w->y; w->sw = w->w; w->sh = w->h;
                        w->x = 0; w->y = 0; w->w = (unsigned int)fb.width; w->h = panel_y;
                    } else {
                        w->x = w->sx; w->y = w->sy; w->w = w->sw; w->h = w->sh;
                    }
                    w->maximized = !w->maximized;
                    open_menu = MENU_NONE; redraw_screen(); return;
                }
                if (in_rect(mouse_x, mouse_y, w->x + w->w - 68, w->y + 4, 20, 16)) {
                    w->minimized = 1; open_menu = MENU_NONE; redraw_screen(); return;
                }
                if (in_rect(mouse_x, mouse_y, w->x, w->y, w->w, TITLE_H)) {
                    drag_target = a + 1; drag_off_x = mouse_x - w->x; drag_off_y = mouse_y - w->y;
                    open_menu = MENU_NONE; redraw_screen(); return;
                }
            }
            /* Taskbar buttons. */
            if (in_rect(mouse_x, mouse_y, taskbar_button_x(0), panel_y + 4, 76, 20)) {
                open_menu = open_menu == MENU_START ? MENU_NONE : MENU_START;
                redraw_screen(); return;
            }
            if (in_rect(mouse_x, mouse_y, taskbar_button_x(4), panel_y + 4, 76, 20)) {
                open_menu = open_menu == MENU_APPS ? MENU_NONE : MENU_APPS;
                redraw_screen(); return;
            }
            for (unsigned int a = 0; a < APP_COUNT; a++) {
                if (in_rect(mouse_x, mouse_y, taskbar_button_x(a + 1), panel_y + 4, 76, 20)) {
                    if (!apps[a].open) { apps[a].open = 1; apps[a].minimized = 0; }
                    else apps[a].minimized = !apps[a].minimized;
                    open_menu = MENU_NONE;
                    redraw_screen(); return;
                }
            }
            if (in_rect(mouse_x, mouse_y, panel_x, panel_y, panel_w, panel_h)) {
                drag_target = 10; drag_off_x = mouse_x - panel_x; drag_off_y = mouse_y - panel_y;
                open_menu = MENU_NONE;
            } else {
                open_menu = MENU_NONE;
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
    panel_x = 0;
    panel_y = (unsigned int)fb.height - panel_h;
    cols = (apps[APP_ACC].w - 10 - 8) / CHAR_W;
    rows = (apps[APP_ACC].h - TITLE_H - 8 - 4) / LINE_H;
    if (cols > ROW_W / CHAR_W - 1) cols = ROW_W / CHAR_W - 1;
    if (rows > MAX_ROWS - 1) rows = MAX_ROWS - 1;
    if (cols == 0) cols = 1;
    if (rows == 0) rows = 1;
    for (int a = 0; a < APP_COUNT; a++) {
        if (apps[a].x + apps[a].w > fb.width) apps[a].x = fb.width - apps[a].w;
        if (apps[a].y + apps[a].h > fb.height) apps[a].y = fb.height - apps[a].h;
    }
    mouse_x = (long)(fb.width / 2);
    mouse_y = (long)(fb.height / 2);
    redraw_screen();
    newline();
    acc_draw_text("=== AlphaOS GUI1 Desktop ===\n");
    acc_draw_text("Loading ACC - starting services...\n");
    acc_draw_text("ACC locked: send 'auth <token>' to unlock.\n");
    draw_prompt_row();
    present_changes();

    for (;;) {
        struct InputEvent ev;
        if (sys6(SYS_KINPUT_POLL, (long)&ev, 0, 0, 0, 0, 0) == 0) {
            __asm__ volatile("pause");
            continue;
        }
        if (ev.event_type == INPUT_EVENT_KEY &&
            (ev.value == KEY_EVENT_PRESS || ev.value == KEY_EVENT_REPEAT)) handle_key(&ev);
        else if (ev.event_type == INPUT_EVENT_MOUSE) handle_mouse(&ev);
        present_changes();
    }
}

static size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}
