// A stand-in for the Matrix core with canned data, for looking at the screens without a
// server. Built only with `make FAKE=1`.
#ifdef MX_FAKE_CORE
#include <jansson.h>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>
#include "mxcore.h"

struct MxCore {
    std::string state = "logged_out";
    uint32_t gen = 1;
    bool open = false, verify = false, verified = false;
    std::string phase;
    std::vector<std::string> sent;
};

static char* dup(const std::string& s) { return strdup(s.c_str()); }

extern "C" {
MxCore* mx_new(const char*) { return new MxCore(); }
void mx_free(MxCore* c) { delete c; }
char* mx_poll_request(MxCore*, int, uint64_t) { return nullptr; }
void mx_on_response(MxCore*, uint32_t, int, const uint8_t*, size_t, uint64_t) {}
uint32_t mx_generation(MxCore* c) { return c->gen; }
char* mx_take_store(MxCore*) { return nullptr; }
void mx_string_free(char* s) { free(s); }

void mx_command(MxCore* c, const char* json, uint64_t) {
    json_t* o = json_loads(json, 0, nullptr);
    if (!o) return;
    std::string cmd = json_string_value(json_object_get(o, "cmd"));
    if (cmd == "login") c->state = "ready";
    if (cmd == "logout") { c->state = "logged_out"; c->open = false; }
    if (cmd == "open_room") c->open = true;
    if (cmd == "close_room") c->open = false;
    if (cmd == "send_text") c->sent.push_back(json_string_value(json_object_get(o, "body")));
    if (cmd == "verify_start") { c->verify = true; c->phase = "show_emoji"; }
    if (cmd == "verify_confirm") { c->phase = "done"; c->verified = true; }
    if (cmd == "verify_cancel") c->verify = false;
    c->gen++;
    json_decref(o);
}

char* mx_snapshot(MxCore* c) {
    json_t* root = json_pack("{s:s, s:n, s:s, s:s, s:s, s:b}", "state", c->state.c_str(), "error",
                             "user_id", "@alex:example.org", "device_id", "FAKEDEVICE",
                             "homeserver", "https://example.org", "verified", (int)c->verified);
    json_t* rooms = json_array();
    uint64_t now = 1798272000000ULL;
    json_array_append_new(rooms, json_pack("{s:s,s:s,s:s,s:I,s:i,s:b,s:b,s:s}", "id", "!i", "name", "Jordan", "last", "", "last_ts", (json_int_t)0, "unread", 0, "encrypted", 0, "invite", 1, "inviter", "Jordan"));
    json_array_append_new(rooms, json_pack("{s:s,s:s,s:s,s:I,s:i,s:b,s:b,s:n}", "id", "!a", "name", "Robin", "last", "You: Thanks!", "last_ts", (json_int_t)now, "unread", 0, "encrypted", 1, "invite", 0, "inviter"));
    json_array_append_new(rooms, json_pack("{s:s,s:s,s:s,s:I,s:i,s:b,s:b,s:n}", "id", "!b", "name", "Sam", "last", "Dinner at 7?", "last_ts", (json_int_t)(now - 5000000), "unread", 1, "encrypted", 1, "invite", 0, "inviter"));
    json_array_append_new(rooms, json_pack("{s:s,s:s,s:s,s:I,s:i,s:b,s:b,s:n}", "id", "!c", "name", "Family", "last", "Mum: sent a photo", "last_ts", (json_int_t)(now - 90000000), "unread", 12, "encrypted", 1, "invite", 0, "inviter"));
    for (int i = 0; i < 6; i++)
        json_array_append_new(rooms, json_pack("{s:s,s:s,s:s,s:I,s:i,s:b,s:b,s:n}", "id", "!x", "name", ("Room number " + std::to_string(i + 1)).c_str(), "last", "An older message that is long enough to need cutting off at the edge", "last_ts", (json_int_t)(now - 200000000LL * (i + 1)), "unread", 0, "encrypted", 0, "invite", 0, "inviter"));
    json_object_set_new(root, "rooms", rooms);
    if (c->open) {
        json_t* msgs = json_array();
        auto add = [&](const char* who, bool mine, const char* kind, const std::string& body, const char* status) {
            json_array_append_new(msgs, json_pack("{s:s,s:s,s:s,s:b,s:I,s:s,s:s,s:s}", "id", std::to_string(json_array_size(msgs)).c_str(), "sender", mine ? "@alex:example.org" : "@robin:example.org", "sender_name", who, "mine", (int)mine, "ts", (json_int_t)(now - 600000 + 60000 * json_array_size(msgs)), "kind", kind, "body", body.c_str(), "status", status));
        };
        add("Robin", false, "state", "Robin joined", "sent");
        add("Robin", false, "text", "The train gets in at 18:40. I can pick up bread on the way if the bakery is still open by then.", "sent");
        add("Alex", true, "text", "Perfect. See you at the station.", "sent");
        add("Robin", false, "image", "sent a photo", "sent");
        add("Robin", false, "undecryptable", "Waiting for this message...", "sent");
        add("Alex", true, "text", "Thanks!", "sent");
        for (const std::string& s : c->sent) add("Alex", true, "text", s, "sending");
        json_object_set_new(root, "open_room", json_pack("{s:s,s:s,s:b,s:b,s:b,s:[s],s:o}", "id", "!a", "name", "Robin", "encrypted", 1, "can_load_older", 0, "loading_older", 0, "typing", "Robin", "messages", msgs));
    } else {
        json_object_set_new(root, "open_room", json_null());
    }
    if (c->verify) {
        json_t* emoji = json_array();
        for (const char* n : {"Dog", "Lion", "Unicorn", "Mushroom", "Banana", "Rocket", "Headphones"})
            json_array_append_new(emoji, json_pack("{s:s,s:s}", "symbol", "", "name", n));
        json_object_set_new(root, "verification", json_pack("{s:s,s:s,s:o}", "phase", c->phase.c_str(), "other", "Alex's phone", "emoji", emoji));
    } else {
        json_object_set_new(root, "verification", json_null());
    }
    char* s = json_dumps(root, JSON_COMPACT);
    json_decref(root);
    return s;
}
}
#endif
