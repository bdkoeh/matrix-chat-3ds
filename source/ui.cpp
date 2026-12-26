#include "ui.h"
#include <cmath>

namespace ui {

static Palette g_light, g_dark;
static bool g_isDark = false;
static C2D_TextBuf g_buf;
static Touch g_touch{};
static touchPosition g_lastPos{};

void init() {
    g_light = {C2D_Color32(0xD4, 0x00, 0x0F, 0xFF), C2D_Color32(0xFF, 0xFF, 0xFF, 0xFF),
               C2D_Color32(0xD4, 0x00, 0x0F, 0x99)};
    g_dark = {C2D_Color32(0xFF, 0x54, 0x54, 0xFF), C2D_Color32(0x0F, 0x0A, 0x0A, 0xFF),
              C2D_Color32(0xFF, 0x54, 0x54, 0x99)};
    g_buf = C2D_TextBufNew(8192);
}

void exit() { C2D_TextBufDelete(g_buf); }
void setDark(bool dark) { g_isDark = dark; }
const Palette& pal() { return g_isDark ? g_dark : g_light; }
const Touch& touch() { return g_touch; }

void beginFrame() {
    C2D_TextBufClear(g_buf);
    u32 held = hidKeysHeld(), down = hidKeysDown(), up = hidKeysUp();
    g_touch.down = held & KEY_TOUCH;
    g_touch.pressed = down & KEY_TOUCH;
    g_touch.released = up & KEY_TOUCH;
    if (g_touch.down) hidTouchRead(&g_lastPos);
    g_touch.x = g_lastPos.px;
    g_touch.y = g_lastPos.py;
}

// Same field maths as LavaBackground in Theme.swift, at the 3DS's pixel sizes.
void lava(float width, float height, double time, float eye) {
    struct Blob { double size, fx, fy, px, py, pulse; };
    static const Blob blobs[] = {
        {0.23, 0.031, 0.023, 0.0, 1.3, 0.11},
        {0.17, 0.019, 0.037, 2.1, 0.4, 0.07},
        {0.13, 0.043, 0.029, 4.0, 2.9, 0.13},
        {0.10, 0.027, 0.047, 5.2, 4.4, 0.09},
    };
    const double base = fmin(width, height);
    double bx[4], by[4], br2[4];
    for (int i = 0; i < 4; i++) {
        const Blob& b = blobs[i];
        bx[i] = (0.5 + 0.34 * sin(time * b.fx * 2 * M_PI + b.px) + 0.12 * sin(time * b.fy * 1.7 + b.py)) * width;
        by[i] = (0.5 + 0.38 * sin(time * b.fy * 2 * M_PI + b.py) + 0.10 * sin(time * b.fx * 2.3 + b.px)) * height;
        double r = base * b.size * (1 + 0.12 * sin(time * b.pulse * 2 * M_PI + b.px));
        br2[i] = r * r;
    }
    const double step = 7, biggest = step * 0.40;
    const u32 ink = pal().ink;
    for (double y = step / 2; y < height; y += step) {
        for (double x = step / 2; x < width; x += step) {
            double field = 0;
            for (int i = 0; i < 4; i++) {
                double dx = x - bx[i], dy = y - by[i];
                field += br2[i] / (dx * dx + dy * dy + 1);
            }
            if (field <= 0.55) continue;
            double t = fmin(1.0, (field - 0.55) / 0.95);
            double radius = biggest * t * t * (3 - 2 * t);
            if (radius > 0.35) C2D_DrawCircleSolid(x + eye * (2.0 + 5.0 * t), y, 0, radius, ink);
        }
    }
}

static float scaleFor(float size) { return size / 30.0f; }  // system font is ~30px tall at 1.0

// Width of one character in the system font at scale 1.
static float glyphWidth(u32 code) {
    int index = fontGlyphIndexFromCodePoint(nullptr, code);
    return fontGetCharWidthInfo(nullptr, index)->charWidth;
}

float textWidth(float size, const std::string& s) {
    float w = 0;
    const u8* p = (const u8*)s.c_str();
    while (*p) {
        u32 code;
        ssize_t n = decode_utf8(&code, p);
        if (n <= 0) break;
        p += n;
        w += glyphWidth(code);
    }
    return w * scaleFor(size);
}

std::vector<std::string> wrap(float size, const std::string& s, float maxWidth, size_t maxLines) {
    std::vector<std::string> lines;
    const float sc = scaleFor(size);
    std::string line;
    float lineW = 0;
    size_t lastSpace = std::string::npos;  // byte index in `line` of the last space
    float widthAtSpace = 0;
    const u8* p = (const u8*)s.c_str();
    auto flush = [&]() {
        lines.push_back(line);
        line.clear();
        lineW = 0;
        lastSpace = std::string::npos;
    };
    while (*p) {
        if (maxLines && lines.size() >= maxLines) break;
        u32 code;
        ssize_t n = decode_utf8(&code, p);
        if (n <= 0) break;
        if (code == '\n') {
            flush();
            p += n;
            continue;
        }
        if (code == '\r') {
            p += n;
            continue;
        }
        float w = glyphWidth(code) * sc;
        if (lineW + w > maxWidth && !line.empty()) {
            if (code == ' ') {  // the space itself ends the line
                flush();
                p += n;
                continue;
            }
            if (lastSpace != std::string::npos) {
                std::string rest = line.substr(lastSpace + 1);
                float restW = lineW - widthAtSpace;
                line.resize(lastSpace);
                lines.push_back(line);
                line = rest;
                lineW = restW;
                lastSpace = std::string::npos;
            } else {
                flush();
            }
        }
        if (code == ' ') {
            lastSpace = line.size();
            widthAtSpace = lineW + w;
        }
        line.append((const char*)p, n);
        lineW += w;
        p += n;
    }
    if (!line.empty() || lines.empty()) {
        if (!maxLines || lines.size() < maxLines) lines.push_back(line);
    }
    if (maxLines && *p && !lines.empty()) lines.back() = fit(size, lines.back() + "...", maxWidth);
    return lines;
}

std::string fit(float size, const std::string& s, float maxWidth) {
    if (textWidth(size, s) <= maxWidth) return s;
    const float sc = scaleFor(size);
    const float dots = glyphWidth('.') * 3 * sc;
    std::string out;
    float w = 0;
    const u8* p = (const u8*)s.c_str();
    while (*p) {
        u32 code;
        ssize_t n = decode_utf8(&code, p);
        if (n <= 0) break;
        float cw = glyphWidth(code) * sc;
        if (w + cw + dots > maxWidth) break;
        out.append((const char*)p, n);
        w += cw;
        p += n;
    }
    while (!out.empty() && out.back() == ' ') out.pop_back();
    return out + "...";
}

float textBold(float x, float y, float size, u32 color, const std::string& s, Align align) {
    text(x + 0.6f, y, size, color, s, align);
    return text(x, y, size, color, s, align);
}

float textHeight(float size, const std::string& s, float wrapWidth) {
    C2D_Text t;
    C2D_TextParse(&t, g_buf, s.c_str());
    float w = 0, h = 0;
    C2D_TextGetDimensions(&t, scaleFor(size), scaleFor(size), &w, &h);
    if (wrapWidth > 0 && w > wrapWidth) h *= ceilf(w / wrapWidth);  // rough, for layout only
    return h;
}

float text(float x, float y, float size, u32 color, const std::string& s, Align align, float wrapWidth) {
    C2D_Text t;
    C2D_TextParse(&t, g_buf, s.c_str());
    C2D_TextOptimize(&t);
    float sc = scaleFor(size), w = 0, h = 0;
    C2D_TextGetDimensions(&t, sc, sc, &w, &h);
    u32 flags = C2D_WithColor;
    if (align == Align::Center) flags |= C2D_AlignCenter;
    if (align == Align::Right) flags |= C2D_AlignRight;
    if (wrapWidth > 0) {
        C2D_DrawText(&t, flags | C2D_WordWrap, x, y, 0, sc, sc, color, wrapWidth);
    } else {
        C2D_DrawText(&t, flags, x, y, 0, sc, sc, color);
    }
    return w;
}

void box(float x, float y, float w, float h, u32 color) { C2D_DrawRectSolid(x, y, 0, w, h, color); }
void rule(float x, float y, float w) { box(x, y, w, 1, pal().ink); }

void border(float x, float y, float w, float h) {
    u32 c = pal().ink;
    box(x, y, w, 1, c);
    box(x, y + h - 1, w, 1, c);
    box(x, y, 1, h, c);
    box(x + w - 1, y, 1, h, c);
}

void onPaper(float x, float y, float w, float h) { box(x, y, w, h, pal().paper); }

bool button(float x, float y, float w, float h, const std::string& label, bool filled, bool enabled) {
    const Touch& t = g_touch;
    bool inside = t.x >= x && t.x < x + w && t.y >= y && t.y < y + h;
    bool held = enabled && t.down && inside;
    u32 ink = pal().ink, paper = pal().paper;
    if (!enabled) ink = pal().faint;
    bool fill = filled != held;  // invert while pressed
    box(x, y, w, h, fill ? ink : paper);
    if (!fill || !enabled) border(x, y, w, h);
    float size = 15;
    text(x + w / 2, y + (h - size * 1.2f) / 2, size, fill ? paper : ink, label, Align::Center);
    return enabled && t.released && inside;
}

}  // namespace ui
