// Matrix Chat 3DS: the screens. The top screen is for reading (in 3D when the slider
// is up), the bottom screen is for touching.
#include <3ds.h>
#include <citro2d.h>
#include <jansson.h>
#include <algorithm>
#include <cstdio>
#include <functional>
#include <string>
#include <vector>
#include "model.h"
#include "net.h"
#include "ui.h"

extern "C" {
void platformInit(void);
void platformExit(void);
void logLine(const char* fmt, ...);
}

using ui::Align;

namespace {

const char* CONFIG_PATH = "sdmc:/3ds/matrix-chat-3ds/config.json";
// Developer aid: if this file exists the app signs in by itself (see docs/testing.md).
const char* AUTOLOGIN_PATH = "sdmc:/3ds/matrix-chat-3ds/autologin.json";

Model g_model;
// Work to do after the frame is finished (the system keyboard must not open mid-frame).
std::function<void()> g_after;
double g_time = 0;
std::string g_fatal;

// Sign-in form
std::string g_homeserver, g_user, g_password;
// Chat list
int g_selected = 0;
float g_listScroll = 0;
bool g_dragging = false;
float g_dragStartY = 0, g_dragStartScroll = 0, g_dragMoved = 0;
// Conversation
float g_chatScroll = 0;          // pixels up from the newest message
std::string g_lastSeenMessage;   // to send read receipts and keep the view pinned
// Settings
bool g_settingsOpen = false;
bool g_dark = false;
bool g_confirmSignOut = false;
// Automatic test actions
bool g_autoOpen = false, g_autoAccept = false;
std::string g_autoOpenName;
std::string g_autoSend;

struct Bubble {
    const Message* msg;
    std::vector<std::string> lines;
    bool showSender;
    float height;
};
std::vector<Bubble> g_bubbles;
float g_bubblesHeight = 0;

// ---------------------------------------------------------------------------------------

std::string readFile(const char* path) {
    std::string out;
    FILE* f = fopen(path, "rb");
    if (!f) return out;
    char buf[1024];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0) out.append(buf, n);
    fclose(f);
    return out;
}

std::string jsonStr(json_t* o, const char* key) {
    json_t* v = json_object_get(o, key);
    return json_is_string(v) ? json_string_value(v) : "";
}

void loadConfig() {
    json_t* o = json_loads(readFile(CONFIG_PATH).c_str(), 0, nullptr);
    if (!o) return;
    g_homeserver = jsonStr(o, "homeserver");
    g_user = jsonStr(o, "user");
    g_dark = json_is_true(json_object_get(o, "dark"));
    json_decref(o);
}

void saveConfig() {
    json_t* o = json_object();
    json_object_set_new(o, "homeserver", json_string(g_homeserver.c_str()));
    json_object_set_new(o, "user", json_string(g_user.c_str()));
    json_object_set_new(o, "dark", json_boolean(g_dark));
    json_dump_file(o, CONFIG_PATH, JSON_COMPACT);
    json_decref(o);
}

void signIn() {
    if (g_homeserver.empty() || g_user.empty() || g_password.empty()) return;
    saveConfig();
    net::command(makeCommand("login", {{"homeserver", g_homeserver},
                                       {"user", g_user},
                                       {"password", g_password},
                                       {"device_name", "Matrix Chat 3DS"}}));
    g_password.clear();
}

void loadAutologin() {
    json_t* o = json_loads(readFile(AUTOLOGIN_PATH).c_str(), 0, nullptr);
    if (!o) return;
    g_autoOpen = json_is_true(json_object_get(o, "open_first"));
    g_autoOpenName = jsonStr(o, "open");
    if (!g_autoOpenName.empty()) g_autoOpen = true;
    g_autoAccept = json_is_true(json_object_get(o, "accept_invites"));
    g_autoSend = jsonStr(o, "send");
    g_settingsOpen = json_is_true(json_object_get(o, "menu"));
    bool verify = json_is_true(json_object_get(o, "verify"));
    if (g_model.state == "logged_out") {
        g_homeserver = jsonStr(o, "homeserver");
        g_user = jsonStr(o, "user");
        g_password = jsonStr(o, "password");
        signIn();
    }
    if (verify) net::command(makeCommand("verify_start"));
    json_decref(o);
}

// The system keyboard. Returns true if the person pressed OK.
bool keyboard(std::string& value, const char* hint, bool password = false, bool message = false) {
    SwkbdState kb;
    static char buf[1536];
    swkbdInit(&kb, SWKBD_TYPE_NORMAL, 2, message ? 500 : 200);
    swkbdSetHintText(&kb, hint);
    swkbdSetInitialText(&kb, value.c_str());
    swkbdSetButton(&kb, SWKBD_BUTTON_LEFT, "Cancel", false);
    swkbdSetButton(&kb, SWKBD_BUTTON_RIGHT, message ? "Send" : "OK", true);
    if (password) swkbdSetPasswordMode(&kb, SWKBD_PASSWORD_HIDE_DELAY);
    if (message) {
        swkbdSetFeatures(&kb, SWKBD_PREDICTIVE_INPUT | SWKBD_MULTILINE);
        swkbdSetValidation(&kb, SWKBD_NOTEMPTY_NOTBLANK, 0, 0);
    }
    SwkbdButton pressed = swkbdInputText(&kb, buf, sizeof buf);
    if (pressed != SWKBD_BUTTON_RIGHT) return false;
    value = buf;
    return true;
}

std::string clockTime(s64 tsMs) {
    if (tsMs <= 0) return "";
    s64 t = tsMs / 1000 + net::localOffsetSeconds();
    int minutes = (int)((t % 86400 + 86400) % 86400) / 60;
    char buf[8];
    snprintf(buf, sizeof buf, "%02d:%02d", minutes / 60, minutes % 60);
    return buf;
}

// Time for the chat list: the clock time today, otherwise the date.
std::string listTime(s64 tsMs) {
    if (tsMs <= 0) return "";
    s64 off = net::localOffsetSeconds();
    s64 day = (tsMs / 1000 + off) / 86400, today = ((s64)(net::nowMs() / 1000) + off) / 86400;
    if (day == today) return clockTime(tsMs);
    if (day == today - 1) return "Yesterday";
    time_t t = (time_t)(tsMs / 1000 + off);
    struct tm tmv;
    gmtime_r(&t, &tmv);
    char buf[16];
    strftime(buf, sizeof buf, "%b %d", &tmv);
    return buf;
}

enum class Screen { Fatal, SignIn, Verify, Settings, Chat, Rooms };

Screen currentScreen() {
    if (!g_fatal.empty()) return Screen::Fatal;
    if (g_model.state == "logged_out" || g_model.state == "logging_in" || g_model.state.empty())
        return Screen::SignIn;
    if (g_model.verification.active) return Screen::Verify;
    if (g_settingsOpen) return Screen::Settings;
    if (g_model.hasOpen) return Screen::Chat;
    return Screen::Rooms;
}

// ---------------------------------------------------------------------------------------
// Conversation layout

const float BUBBLE_MAX = 250, BUBBLE_PAD = 6, TEXT = 12.5f, LINE = 15, SMALL = 9.5f;

void layoutBubbles() {
    g_bubbles.clear();
    g_bubblesHeight = 0;
    const Message* prev = nullptr;
    for (const Message& m : g_model.messages) {
        Bubble b;
        b.msg = &m;
        bool state = m.kind == "state";
        b.lines = ui::wrap(state ? SMALL + 1 : TEXT, m.body, state ? 340 : BUBBLE_MAX - 2 * BUBBLE_PAD);
        b.showSender = !m.mine && !state && (!prev || prev->sender != m.sender || prev->kind == "state");
        if (state) {
            b.height = b.lines.size() * (SMALL + 4) + 8;
        } else {
            b.height = b.lines.size() * LINE + 2 * BUBBLE_PAD + SMALL + 4 + (b.showSender ? SMALL + 4 : 0) + 6;
        }
        g_bubblesHeight += b.height;
        g_bubbles.push_back(std::move(b));
        prev = &m;
    }
}

void onModelChanged() {
    layoutBubbles();
    if (g_selected >= (int)g_model.rooms.size()) g_selected = std::max(0, (int)g_model.rooms.size() - 1);
    if (g_model.hasOpen) {
        std::string newest = g_model.messages.empty() ? "" : g_model.messages.back().id;
        if (newest != g_lastSeenMessage) {
            g_lastSeenMessage = newest;
            net::command(makeCommand("mark_read", {{"room_id", g_model.openId}}));
        }
    } else {
        g_lastSeenMessage.clear();
        g_chatScroll = 0;
    }
    if (g_autoAccept && g_model.state == "ready") {
        for (const Room& r : g_model.rooms)
            if (r.invite) net::command(makeCommand("accept_invite", {{"room_id", r.id}}));
    }
    if (g_autoOpen && g_model.state == "ready" && !g_model.hasOpen) {
        for (const Room& r : g_model.rooms) {
            if (r.invite || r.name.find(g_autoOpenName) == std::string::npos) continue;
            g_autoOpen = false;
            net::command(makeCommand("open_room", {{"room_id", r.id}}));
            break;
        }
    }
    if (!g_autoSend.empty() && g_model.hasOpen) {
        net::command(makeCommand("send_text", {{"room_id", g_model.openId}, {"body", g_autoSend}}));
        g_autoSend.clear();
    }
}

// ---------------------------------------------------------------------------------------
// Top screen (drawn once per eye; `eye` is -slider, +slider or 0)

void topTitle(const std::string& title, const std::string& sub) {
    const ui::Palette& p = ui::pal();
    float w = std::max(ui::textWidth(30, title), ui::textWidth(11, sub)) + 28;
    ui::onPaper(200 - w / 2, 88, w, sub.empty() ? 44 : 62);
    ui::textBold(200, 94, 30, p.ink, title, Align::Center);
    if (!sub.empty()) ui::text(200, 128, 11, p.ink, sub, Align::Center);
}

void topBar(const std::string& left, const std::string& right) {
    const ui::Palette& p = ui::pal();
    ui::onPaper(0, 0, ui::TOP_W, 22);
    ui::textBold(8, 4, 13, p.ink, ui::fit(13, left, 280));
    if (!right.empty()) ui::text(392, 6, 10, p.ink, right, Align::Right);
    ui::rule(0, 22, ui::TOP_W);
}

void drawTopChat() {
    const ui::Palette& p = ui::pal();
    const float top = 23, bottom = g_model.typing.empty() ? 238 : 222;
    float y = bottom + g_chatScroll;
    for (int i = (int)g_bubbles.size() - 1; i >= 0; i--) {
        const Bubble& b = g_bubbles[i];
        y -= b.height;
        if (y > bottom) continue;
        if (y + b.height < top) break;
        const Message& m = *b.msg;
        if (m.kind == "state") {
            float lineY = y + 4;
            for (const std::string& line : b.lines) {
                float w = ui::textWidth(SMALL + 1, line) + 10;
                ui::onPaper(200 - w / 2, lineY - 1, w, SMALL + 4);
                ui::text(200, lineY, SMALL + 1, p.ink, line, Align::Center);
                lineY += SMALL + 4;
            }
            continue;
        }
        float textW = 0;
        for (const std::string& line : b.lines) textW = std::max(textW, ui::textWidth(TEXT, line));
        std::string stamp = clockTime(m.ts);
        if (m.status == "sending") stamp = "Sending...";
        if (m.status == "failed") stamp = "Not sent";
        textW = std::max(textW, ui::textWidth(SMALL, stamp));
        float w = textW + 2 * BUBBLE_PAD;
        float by = y + (b.showSender ? SMALL + 4 : 0);
        float bh = b.lines.size() * LINE + 2 * BUBBLE_PAD + SMALL + 2;
        float bx = m.mine ? ui::TOP_W - 8 - w : 8;
        if (b.showSender) {
            std::string name = ui::fit(SMALL, m.senderName.empty() ? m.sender : m.senderName, 240);
            ui::onPaper(8, y, ui::textWidth(SMALL, name) + 8, SMALL + 3);
            ui::text(12, y, SMALL, p.ink, name);
        }
        bool waiting = m.kind == "undecryptable";
        u32 fg = m.mine ? p.paper : (waiting ? p.faint : p.ink);
        ui::box(bx, by, w, bh, m.mine ? p.ink : p.paper);
        if (!m.mine) ui::border(bx, by, w, bh);
        float lineY = by + BUBBLE_PAD - 1;
        for (const std::string& line : b.lines) {
            ui::text(bx + BUBBLE_PAD, lineY, TEXT, fg, line);
            lineY += LINE;
        }
        ui::text(bx + w - BUBBLE_PAD, lineY + 1, SMALL, fg, stamp, Align::Right);
    }
    if (g_bubbles.empty()) {
        std::string hint = g_model.loadingOlder ? "Loading..." : "No messages yet";
        float w = ui::textWidth(12, hint) + 16;
        ui::onPaper(200 - w / 2, 110, w, 20);
        ui::text(200, 113, 12, p.ink, hint, Align::Center);
    }
    if (!g_model.typing.empty()) {
        std::string who = g_model.typing[0];
        if (g_model.typing.size() > 1) who += " and others";
        who += g_model.typing.size() > 1 ? " are typing..." : " is typing...";
        ui::onPaper(0, 223, ui::TOP_W, 17);
        ui::rule(0, 223, ui::TOP_W);
        ui::text(8, 226, 10, p.ink, ui::fit(10, who, 380));
    }
    std::string right = g_model.openEncrypted ? "Encrypted" : "Not encrypted";
    if (g_model.loadingOlder) right = "Loading older...";
    topBar(g_model.openName, right);
}

void drawTopRooms() {
    const ui::Palette& p = ui::pal();
    topBar("Matrix Chat", g_model.state == "syncing" ? "Catching up..." : g_model.userId);
    if (g_model.rooms.empty()) {
        topTitle("Chats", g_model.state == "syncing" ? "Loading your chats..." : "No chats yet");
        return;
    }
    const Room& r = g_model.rooms[std::min(g_selected, (int)g_model.rooms.size() - 1)];
    std::string body = r.invite ? ("Invitation" + (r.inviter.empty() ? "" : " from " + r.inviter)) : r.last;
    std::vector<std::string> lines = ui::wrap(13, body, 300, 5);
    float h = 44 + lines.size() * 16 + 22;
    float y = 120 - h / 2 + 11;
    ui::onPaper(40, y, 320, h);
    ui::border(40, y, 320, h);
    ui::textBold(50, y + 8, 20, p.ink, ui::fit(20, r.name, 300));
    ui::rule(50, y + 36, 300);
    float lineY = y + 42;
    for (const std::string& line : lines) {
        ui::text(50, lineY, 13, p.ink, line);
        lineY += 16;
    }
    std::string foot = listTime(r.lastTs);
    if (r.encrypted) foot += foot.empty() ? "Encrypted" : "  -  Encrypted";
    ui::text(350, y + h - 17, 10, p.ink, foot, Align::Right);
}

void drawTop(float eye) {
    ui::lava(ui::TOP_W, ui::SCREEN_H, g_time, eye);
    switch (currentScreen()) {
        case Screen::Fatal:
            topTitle("Matrix Chat", "Something went wrong");
            break;
        case Screen::SignIn:
            topTitle("Matrix Chat", "End-to-end encrypted chat for Matrix");
            break;
        case Screen::Verify:
            topTitle("Verify", "Compare with your other device");
            break;
        case Screen::Settings:
            topTitle("Settings", g_model.userId);
            break;
        case Screen::Chat:
            drawTopChat();
            break;
        case Screen::Rooms:
            drawTopRooms();
            break;
    }
}

// ---------------------------------------------------------------------------------------
// Bottom screen

void header(const std::string& title, bool back, const char* rightLabel, bool& backPressed, bool& rightPressed) {
    const ui::Palette& p = ui::pal();
    ui::onPaper(0, 0, ui::BOT_W, 34);
    float x = 10;
    backPressed = rightPressed = false;
    if (back) {
        backPressed = ui::button(4, 4, 56, 26, "Back", false);
        x = 68;
    }
    float room = ui::BOT_W - x - (rightLabel ? 76 : 8);
    ui::textBold(x, 8, 16, p.ink, ui::fit(16, title, room));
    if (rightLabel) rightPressed = ui::button(ui::BOT_W - 72, 4, 68, 26, rightLabel, false);
    ui::rule(0, 34, ui::BOT_W);
}

void errorStrip(float y) {
    if (g_model.error.empty()) return;
    const ui::Palette& p = ui::pal();
    std::vector<std::string> lines = ui::wrap(10.5f, g_model.error, 300, 3);
    float h = lines.size() * 13 + 8;
    ui::onPaper(6, y, 308, h);
    ui::border(6, y, 308, h);
    float lineY = y + 4;
    for (const std::string& line : lines) {
        ui::text(10, lineY, 10.5f, p.ink, line);
        lineY += 13;
    }
}

bool field(float y, const char* label, const std::string& value, bool password) {
    const ui::Palette& p = ui::pal();
    const ui::Touch& t = ui::touch();
    ui::onPaper(20, y, 280, 32);
    ui::border(20, y, 280, 32);
    if (value.empty()) {
        ui::text(28, y + 9, 13, p.faint, label);
    } else {
        ui::text(28, y + 9, 13, p.ink, password ? std::string(std::min<size_t>(value.size(), 24), '*') : ui::fit(13, value, 264));
    }
    return t.released && t.x >= 20 && t.x < 300 && t.y >= y && t.y < y + 32;
}

void bottomSignIn() {
    bool a, b;
    header("Sign in", false, nullptr, a, b);
    bool busy = g_model.state == "logging_in";
    if (field(44, "Homeserver (for example matrix.org)", g_homeserver, false) && !busy)
        g_after = [] { keyboard(g_homeserver, "Homeserver, for example matrix.org"); };
    if (field(82, "Username", g_user, false) && !busy) g_after = [] { keyboard(g_user, "Username"); };
    if (field(120, "Password", g_password, true) && !busy)
        g_after = [] { keyboard(g_password, "Password", true); };
    bool ready = !g_homeserver.empty() && !g_user.empty() && !g_password.empty();
    if (ui::button(20, 162, 280, 36, busy ? "Signing in..." : "Sign In", true, ready && !busy)) signIn();
    errorStrip(202);
}

void bottomRooms() {
    const ui::Palette& p = ui::pal();
    const ui::Touch& t = ui::touch();
    const float top = 35, rowH = 46;
    int count = (int)g_model.rooms.size();
    float maxScroll = std::max(0.0f, count * rowH - (ui::SCREEN_H - top));

    u32 down = hidKeysDown(), repeat = hidKeysDownRepeat();
    if (repeat & KEY_DOWN) g_selected = std::min(count - 1, g_selected + 1);
    if (repeat & KEY_UP) g_selected = std::max(0, g_selected - 1);
    if (repeat & (KEY_DOWN | KEY_UP)) {  // keep the selection on screen
        float rowY = g_selected * rowH;
        if (rowY < g_listScroll) g_listScroll = rowY;
        if (rowY + rowH > g_listScroll + (ui::SCREEN_H - top)) g_listScroll = rowY + rowH - (ui::SCREEN_H - top);
    }

    // Dragging scrolls; a tap without dragging opens.
    int tapped = -1;
    if (t.pressed && t.y > top) {
        g_dragging = true;
        g_dragStartY = t.y;
        g_dragStartScroll = g_listScroll;
        g_dragMoved = 0;
    }
    if (g_dragging && t.down) {
        g_dragMoved = std::max(g_dragMoved, std::abs(t.y - g_dragStartY));
        if (g_dragMoved > 6) g_listScroll = g_dragStartScroll - (t.y - g_dragStartY);
    }
    if (g_dragging && t.released) {
        g_dragging = false;
        if (g_dragMoved <= 6) tapped = (int)((t.y - top + g_listScroll) / rowH);
    }
    g_listScroll = std::clamp(g_listScroll, 0.0f, maxScroll);

    for (int i = 0; i < count; i++) {
        float y = top + i * rowH - g_listScroll;
        if (y + rowH < top || y > ui::SCREEN_H) continue;
        const Room& r = g_model.rooms[i];
        bool sel = i == g_selected;
        ui::onPaper(0, y, ui::BOT_W, rowH - 1);
        if (sel) ui::box(0, y, 4, rowH - 1, p.ink);
        std::string when = r.invite ? "" : listTime(r.lastTs);
        float nameRoom = ui::BOT_W - 22 - ui::textWidth(10, when) - 8;
        ui::textBold(12, y + 6, 14, p.ink, ui::fit(14, r.name, nameRoom));
        ui::text(ui::BOT_W - 8, y + 9, 10, p.ink, when, Align::Right);
        if (r.invite) {
            ui::text(12, y + 26, 11, p.ink, ui::fit(11, "Invitation" + (r.inviter.empty() ? "" : " from " + r.inviter), 150));
            if (ui::button(170, y + 22, 68, 20, "Accept")) {
                net::command(makeCommand("accept_invite", {{"room_id", r.id}}));
                tapped = -1;
            }
            if (ui::button(244, y + 22, 68, 20, "Decline", false)) {
                net::command(makeCommand("decline_invite", {{"room_id", r.id}}));
                tapped = -1;
            }
            if (tapped == i) tapped = -1;
        } else {
            float room = ui::BOT_W - 24 - (r.unread > 0 ? 30 : 0);
            ui::text(12, y + 26, 11, p.faint, ui::fit(11, r.last, room));
            if (r.unread > 0) {
                std::string n = r.unread > 99 ? "99+" : std::to_string(r.unread);
                float w = std::max(18.0f, ui::textWidth(10, n) + 8);
                ui::box(ui::BOT_W - 8 - w, y + 25, w, 15, p.ink);
                ui::text(ui::BOT_W - 8 - w / 2, y + 27, 10, p.paper, n, Align::Center);
            }
        }
        ui::rule(12, y + rowH - 1, ui::BOT_W - 12);
    }
    if (count == 0) {
        std::string hint = g_model.state == "syncing" ? "Loading your chats..." : "No chats yet";
        ui::onPaper(60, 110, 200, 22);
        ui::text(160, 114, 12, p.ink, hint, Align::Center);
    }

    bool a, menu;
    header("Chats", false, "Menu", a, menu);
    if (menu) {
        g_settingsOpen = true;
        g_confirmSignOut = false;
        return;
    }
    if (!g_model.error.empty()) errorStrip(ui::SCREEN_H - 52);

    if ((down & KEY_A) && count > 0) tapped = g_selected;
    if (tapped >= 0 && tapped < count && !g_model.rooms[tapped].invite) {
        g_selected = tapped;
        g_chatScroll = 0;
        net::command(makeCommand("open_room", {{"room_id", g_model.rooms[tapped].id}}));
    }
}

void writeMessage() {
    std::string text;
    if (keyboard(text, "Message", false, true)) {
        net::command(makeCommand("send_text", {{"room_id", g_model.openId}, {"body", text}}));
        g_chatScroll = 0;
    }
}

void bottomChat() {
    const ui::Palette& p = ui::pal();
    u32 down = hidKeysDown(), held = hidKeysHeld();
    bool back, right;
    header(g_model.openName, true, nullptr, back, right);

    // Scrolling the conversation on the top screen.
    circlePosition pad;
    hidCircleRead(&pad);
    float speed = 0;
    if (held & KEY_DUP) speed = 5;
    if (held & KEY_DDOWN) speed = -5;
    if (std::abs(pad.dy) > 30) speed = pad.dy / 14.0f;
    g_chatScroll += speed;
    float maxScroll = std::max(0.0f, g_bubblesHeight - (238 - 23));
    if (g_chatScroll >= maxScroll && speed > 0 && g_model.canLoadOlder && !g_model.loadingOlder)
        net::command(makeCommand("load_older", {{"room_id", g_model.openId}}));
    g_chatScroll = std::clamp(g_chatScroll, 0.0f, maxScroll);

    ui::onPaper(20, 70, 280, 76);
    ui::border(20, 70, 280, 76);
    ui::text(160, 78, 11, p.ink, g_model.openEncrypted ? "Messages here are end-to-end encrypted" : "This chat is not encrypted", Align::Center);
    bool write = ui::button(32, 100, 256, 36, "Write a message");
    ui::onPaper(40, 200, 240, 30);
    ui::text(160, 203, 10, p.ink, "Up / Down scrolls  -  A writes  -  B goes back", Align::Center);
    if (g_chatScroll > 0 && ui::button(100, 160, 120, 26, "Newest", false)) g_chatScroll = 0;
    errorStrip(38);

    if (back || (down & KEY_B)) {
        net::command(makeCommand("close_room"));
        return;
    }
    if (write || (down & KEY_A)) g_after = writeMessage;
}

void bottomSettings() {
    const ui::Palette& p = ui::pal();
    bool back, right;
    header("Settings", true, nullptr, back, right);
    ui::onPaper(10, 42, 300, 58);
    ui::text(16, 46, 11, p.ink, ui::fit(11, "Account: " + g_model.userId, 288));
    ui::text(16, 62, 11, p.ink, ui::fit(11, "Server: " + g_model.homeserver, 288));
    ui::text(16, 78, 11, p.ink, ui::fit(11, "This device: " + g_model.deviceId + (g_model.verified ? "  (verified)" : "  (not verified)"), 288));
    if (ui::button(20, 108, 280, 30, g_model.verified ? "Verify with another device again" : "Verify this device", !g_model.verified))
        net::command(makeCommand("verify_start"));
    if (ui::button(20, 146, 280, 30, g_dark ? "Light paper" : "Dark paper", false)) {
        g_dark = !g_dark;
        ui::setDark(g_dark);
        saveConfig();
    }
    if (ui::button(20, 184, 280, 30, g_confirmSignOut ? "Tap again to sign out" : "Sign out", false)) {
        if (g_confirmSignOut) {
            net::command(makeCommand("logout"));
            g_settingsOpen = false;
        }
        g_confirmSignOut = !g_confirmSignOut;
    }
    ui::onPaper(60, 220, 200, 16);
    ui::text(160, 222, 9.5f, p.ink, "START closes the app", Align::Center);
    if (back || (hidKeysDown() & KEY_B)) g_settingsOpen = false;
}

void bottomVerify() {
    const ui::Palette& p = ui::pal();
    const Verification& v = g_model.verification;
    bool a, b;
    header("Verify device", false, nullptr, a, b);
    std::string other = v.other.empty() ? "your other device" : v.other;
    auto message = [&](const std::string& text) {
        std::vector<std::string> lines = ui::wrap(12, text, 290);
        float h = lines.size() * 16 + 10;
        ui::onPaper(10, 42, 300, h);
        float y = 47;
        for (const std::string& line : lines) {
            ui::text(160, y, 12, p.ink, line, Align::Center);
            y += 16;
        }
    };
    if (v.phase == "incoming_request") {
        message(other + " wants to verify this console. Only accept if you started this yourself.");
        if (ui::button(20, 150, 135, 36, "Accept")) net::command(makeCommand("verify_accept"));
        if (ui::button(165, 150, 135, 36, "Cancel", false)) net::command(makeCommand("verify_cancel"));
    } else if (v.phase == "waiting") {
        message("Waiting for " + other + ". Open your other Matrix app and accept the verification request there.");
        if (ui::button(90, 170, 140, 32, "Cancel", false)) net::command(makeCommand("verify_cancel"));
    } else if (v.phase == "show_emoji") {
        message("Do both devices show these seven pictures, in this order?");
        ui::onPaper(10, 84, 300, 86);
        for (size_t i = 0; i < v.emoji.size() && i < 7; i++) {
            float x = i < 4 ? 14 + i * 74 : 51 + (i - 4) * 74;
            float y = i < 4 ? 90 : 130;
            ui::border(x, y, 70, 34);
            ui::text(x + 35, y + 3, 9, p.faint, std::to_string(i + 1), Align::Center);
            ui::textBold(x + 35, y + 14, 12, p.ink, ui::fit(12, v.emoji[i].second, 66), Align::Center);
        }
        if (ui::button(20, 184, 135, 40, "They match")) net::command(makeCommand("verify_confirm"));
        if (ui::button(165, 184, 135, 40, "They don't", false)) net::command(makeCommand("verify_cancel"));
    } else if (v.phase == "done") {
        message("Verified. This console can now be trusted by your other devices.");
        if (ui::button(90, 150, 140, 36, "Done")) net::command(makeCommand("verify_cancel"));
    } else {
        message("The verification was cancelled.");
        if (ui::button(90, 150, 140, 36, "Close")) net::command(makeCommand("verify_cancel"));
    }
}

void bottomFatal() {
    const ui::Palette& p = ui::pal();
    std::vector<std::string> lines = ui::wrap(12, g_fatal + " Press START to close.", 280);
    ui::onPaper(10, 60, 300, lines.size() * 16 + 12);
    float y = 66;
    for (const std::string& line : lines) {
        ui::text(160, y, 12, p.ink, line, Align::Center);
        y += 16;
    }
}

void drawBottom() {
    ui::lava(ui::BOT_W, ui::SCREEN_H, g_time + 300);
    switch (currentScreen()) {
        case Screen::Fatal: bottomFatal(); break;
        case Screen::SignIn: bottomSignIn(); break;
        case Screen::Verify: bottomVerify(); break;
        case Screen::Settings: bottomSettings(); break;
        case Screen::Chat: bottomChat(); break;
        case Screen::Rooms: bottomRooms(); break;
    }
}

}  // namespace

int main(int, char**) {
    platformInit();
    osSetSpeedupEnable(true);  // New 3DS: faster processor mode (no effect on older models)
    romfsInit();
    gfxInitDefault();
    gfxSet3D(true);
    C3D_Init(C3D_DEFAULT_CMDBUF_SIZE);
    C2D_Init(C2D_DEFAULT_MAX_OBJECTS * 2);
    C2D_Prepare();
    ui::init();
    hidSetRepeatParameters(18, 5);

    C3D_RenderTarget* topL = C2D_CreateScreenTarget(GFX_TOP, GFX_LEFT);
    C3D_RenderTarget* topR = C2D_CreateScreenTarget(GFX_TOP, GFX_RIGHT);
    C3D_RenderTarget* bot = C2D_CreateScreenTarget(GFX_BOTTOM, GFX_LEFT);

    loadConfig();
    ui::setDark(g_dark);
    if (!net::start(g_fatal)) logLine("start failed: %s", g_fatal.c_str());
    if (net::refresh(g_model)) onModelChanged();
    loadAutologin();

    u64 start = osGetTime();
    while (aptMainLoop()) {
        hidScanInput();
        if (hidKeysDown() & KEY_START) break;
        if (net::refresh(g_model)) onModelChanged();
        ui::beginFrame();
        g_time = 40 + (osGetTime() - start) / 1000.0;
        float slider = osGet3DSliderState();

        C3D_FrameBegin(C3D_FRAME_SYNCDRAW);
        for (int eye = 0; eye < (slider > 0 ? 2 : 1); eye++) {
            C3D_RenderTarget* target = eye == 0 ? topL : topR;
            C2D_TargetClear(target, ui::pal().paper);
            C2D_SceneBegin(target);
            drawTop(slider > 0 ? (eye == 0 ? -slider : slider) : 0);
        }
        C2D_TargetClear(bot, ui::pal().paper);
        C2D_SceneBegin(bot);
        drawBottom();
        C3D_FrameEnd(0);
        if (g_after) {
            std::function<void()> work = std::move(g_after);
            g_after = nullptr;
            work();
        }
    }

    net::stop();
    ui::exit();
    C2D_Fini();
    C3D_Fini();
    gfxExit();
    romfsExit();
    platformExit();
    return 0;
}
