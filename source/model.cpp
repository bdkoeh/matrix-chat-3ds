#include "model.h"
#include <jansson.h>

static std::string str(json_t* o, const char* key) {
    json_t* v = json_object_get(o, key);
    return json_is_string(v) ? json_string_value(v) : "";
}
static bool flag(json_t* o, const char* key) { return json_is_true(json_object_get(o, key)); }
static s64 num(json_t* o, const char* key) {
    json_t* v = json_object_get(o, key);
    return json_is_number(v) ? (s64)json_number_value(v) : 0;
}

bool parseSnapshot(const char* json, Model& out) {
    json_error_t err;
    json_t* root = json_loads(json, 0, &err);
    if (!root) return false;
    Model m;
    m.state = str(root, "state");
    m.error = str(root, "error");
    m.userId = str(root, "user_id");
    m.deviceId = str(root, "device_id");
    m.homeserver = str(root, "homeserver");
    m.verified = flag(root, "verified");

    size_t i;
    json_t* v;
    json_array_foreach(json_object_get(root, "rooms"), i, v) {
        Room r;
        r.id = str(v, "id");
        r.name = str(v, "name");
        r.last = str(v, "last");
        r.inviter = str(v, "inviter");
        r.lastTs = num(v, "last_ts");
        r.unread = (int)num(v, "unread");
        r.encrypted = flag(v, "encrypted");
        r.invite = flag(v, "invite");
        m.rooms.push_back(std::move(r));
    }

    json_t* open = json_object_get(root, "open_room");
    if (json_is_object(open)) {
        m.hasOpen = true;
        m.openId = str(open, "id");
        m.openName = str(open, "name");
        m.openEncrypted = flag(open, "encrypted");
        m.canLoadOlder = flag(open, "can_load_older");
        m.loadingOlder = flag(open, "loading_older");
        json_array_foreach(json_object_get(open, "typing"), i, v) {
            if (json_is_string(v)) m.typing.push_back(json_string_value(v));
        }
        json_array_foreach(json_object_get(open, "messages"), i, v) {
            Message msg;
            msg.id = str(v, "id");
            msg.sender = str(v, "sender");
            msg.senderName = str(v, "sender_name");
            msg.kind = str(v, "kind");
            msg.body = str(v, "body");
            msg.status = str(v, "status");
            msg.mine = flag(v, "mine");
            msg.ts = num(v, "ts");
            m.messages.push_back(std::move(msg));
        }
    }

    json_t* ver = json_object_get(root, "verification");
    if (json_is_object(ver)) {
        m.verification.active = true;
        m.verification.phase = str(ver, "phase");
        m.verification.other = str(ver, "other");
        json_array_foreach(json_object_get(ver, "emoji"), i, v) {
            m.verification.emoji.emplace_back(str(v, "symbol"), str(v, "name"));
        }
    }
    json_decref(root);
    out = std::move(m);
    return true;
}

std::string makeCommand(const std::string& cmd,
                        std::initializer_list<std::pair<const char*, std::string>> fields) {
    json_t* o = json_object();
    json_object_set_new(o, "cmd", json_string(cmd.c_str()));
    for (const auto& f : fields) json_object_set_new(o, f.first, json_string(f.second.c_str()));
    char* s = json_dumps(o, JSON_COMPACT);
    std::string out = s ? s : "{}";
    free(s);
    json_decref(o);
    return out;
}
