// Runs the Matrix core: two background threads perform the HTTP requests the core asks
// for (one for the long-polling sync, one for everything else), and the screens read
// the latest snapshot. See docs/core-api.md.
#pragma once
#include <3ds.h>
#include <string>
#include "model.h"

namespace net {

// Starts networking and the core (loading the saved session if there is one).
// Returns false with a reason if the console's network stack is unavailable.
bool start(std::string& whyNot);
// Stops the threads and saves the session.
void stop();

// Sends a command to the core (build it with makeCommand).
void command(const std::string& json);

// Copies the newest snapshot into `model` if it changed. Returns true when it did.
bool refresh(Model& model);

// Unix time in milliseconds by the console's clock.
u64 nowMs();
// Seconds to add to a server timestamp (UTC) to get the console's local time.
// Worked out from server replies, because the 3DS has no time zone setting.
s64 localOffsetSeconds();

}  // namespace net
