// What the screens show: a plain copy of the core's JSON snapshot (docs/core-api.md).
#pragma once
#include <3ds.h>
#include <string>
#include <utility>
#include <vector>

struct Room {
    std::string id, name, last, inviter;
    s64 lastTs = 0;
    int unread = 0;
    bool encrypted = false, invite = false;
};

struct Message {
    std::string id, sender, senderName, kind, body, status;
    bool mine = false;
    s64 ts = 0;
};

struct Verification {
    bool active = false;
    std::string phase, other;
    std::vector<std::pair<std::string, std::string>> emoji;  // symbol, name
};

struct Model {
    std::string state = "logged_out", error, userId, deviceId, homeserver;
    bool verified = false;
    std::vector<Room> rooms;
    bool hasOpen = false;
    std::string openId, openName;
    bool openEncrypted = false, canLoadOlder = false, loadingOlder = false;
    std::vector<std::string> typing;
    std::vector<Message> messages;
    Verification verification;
};

// Fills `out` from snapshot JSON. Returns false (and leaves `out` alone) if it is not valid.
bool parseSnapshot(const char* json, Model& out);

// Builds a command for the core, escaping the values. Pairs are key, value.
std::string makeCommand(const std::string& cmd,
                        std::initializer_list<std::pair<const char*, std::string>> fields = {});
