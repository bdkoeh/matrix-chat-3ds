// C interface to the Rust core in core/ (Matrix protocol logic and encryption).
// Full description: docs/core-api.md.
#pragma once
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct MxCore MxCore;

MxCore*  mx_new(const char* store_json);          // store_json may be NULL (first run)
void     mx_free(MxCore*);

void     mx_command(MxCore*, const char* json, uint64_t now_ms);

char*    mx_poll_request(MxCore*, int lane, uint64_t now_ms);   // NULL = nothing to do now
void     mx_on_response(MxCore*, uint32_t id, int status,
                        const uint8_t* body, size_t len, uint64_t now_ms);

uint32_t mx_generation(MxCore*);                  // changes whenever the snapshot would
char*    mx_snapshot(MxCore*);                    // JSON
char*    mx_take_store(MxCore*);                  // JSON to save, or NULL if unchanged
void     mx_string_free(char*);                   // frees any char* returned above

// Olm + Megolm + signature round trip. Free the result with mxc_free.
char* mxc_selftest(void);
void mxc_free(char* s);

#ifdef __cplusplus
}
#endif
