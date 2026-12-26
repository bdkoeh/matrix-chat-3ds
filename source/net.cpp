#include "net.h"
#include <curl/curl.h>
#include <jansson.h>
#include <malloc.h>
#include <cstdio>
#include <cstring>
#include <ctime>
#include <string>
#include "mxcore.h"

extern "C" void logLine(const char* fmt, ...);

namespace net {

static const char* STORE_PATH = "sdmc:/3ds/matrix-chat-3ds/store.json";
static const char* STORE_TMP = "sdmc:/3ds/matrix-chat-3ds/store.tmp";
static const size_t SOC_BUFFER = 0x100000;
static const size_t THREAD_STACK = 256 * 1024;  // curl + TLS + the core's encryption

static MxCore* g_core = nullptr;
static RecursiveLock g_lock;         // around every mx_* call
static Thread g_threads[2] = {nullptr, nullptr};
static volatile bool g_stop = false;
static u32* g_socBuffer = nullptr;
static u32 g_seenGeneration = 0xFFFFFFFF;
static volatile s64 g_offset = 0;
static volatile bool g_haveOffset = false;
static u64 g_lastSave = 0;
static LightLock g_saveLock;      // one writer of the store file at a time

// The console's clock as if it were UTC. It is really the owner's local time: the 3DS
// has no time zone setting.
static u64 consoleMs() {
    // osGetTime counts milliseconds from 1900; Unix time counts from 1970.
    return osGetTime() - 2208988800000ULL;
}

u64 nowMs() {
    // Real UTC once a server reply has told us how far off the console's clock is.
    return consoleMs() - (s64)g_offset * 1000;
}
s64 localOffsetSeconds() { return g_offset; }

struct Lock {
    Lock() { RecursiveLock_Lock(&g_lock); }
    ~Lock() { RecursiveLock_Unlock(&g_lock); }
};

static std::string readFile(const char* path) {
    std::string out;
    FILE* f = fopen(path, "rb");
    if (!f) return out;
    char buf[4096];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0) out.append(buf, n);
    fclose(f);
    return out;
}

// Saves the session if the core says it changed. Writes a temp file first so a power
// cut cannot leave a half-written session behind.
static void saveStore(bool force) {
    u64 now = osGetTime();
    if (!force && now - g_lastSave < 5000) return;
    LightLock_Lock(&g_saveLock);
    struct Unlock { ~Unlock() { LightLock_Unlock(&g_saveLock); } } unlock;
    char* store;
    {
        Lock l;
        store = mx_take_store(g_core);
    }
    if (!store) return;
    g_lastSave = now;
    FILE* f = fopen(STORE_TMP, "wb");
    if (f) {
        size_t len = strlen(store);
        bool ok = fwrite(store, 1, len, f) == len;
        ok = fclose(f) == 0 && ok;
        if (ok) {
            remove(STORE_PATH);
            rename(STORE_TMP, STORE_PATH);
        } else {
            logLine("store: write failed");
        }
    }
    mx_string_free(store);
}

static size_t onBody(char* data, size_t size, size_t n, void* user) {
    static_cast<std::string*>(user)->append(data, size * n);
    return size * n;
}

// Reads the server's Date header to learn how far the console's clock (local time, no
// zone) is from UTC, rounded to a quarter hour.
static size_t onHeader(char* data, size_t size, size_t n, void*) {
    size_t len = size * n;
    if (len > 6 && strncasecmp(data, "date:", 5) == 0) {
        std::string value(data + 5, len - 5);
        time_t server = curl_getdate(value.c_str(), nullptr);
        if (server > 0) {
            s64 diff = (s64)(consoleMs() / 1000) - (s64)server;
            s64 rounded = ((diff + (diff >= 0 ? 450 : -450)) / 900) * 900;
            g_offset = rounded;
            g_haveOffset = true;
        }
    }
    return len;
}

static int onProgress(void*, curl_off_t, curl_off_t, curl_off_t, curl_off_t) {
    return g_stop ? 1 : 0;  // non-zero aborts the transfer so quitting is quick
}

static void perform(CURL* curl, json_t* req, int& status, std::string& body) {
    const char* method = json_string_value(json_object_get(req, "method"));
    const char* url = json_string_value(json_object_get(req, "url"));
    const char* token = json_string_value(json_object_get(req, "token"));
    json_t* jbody = json_object_get(req, "body");
    long timeout = (long)json_integer_value(json_object_get(req, "timeout_ms"));
    if (!method || !url) {
        status = 0;
        body = "bad request from core";
        return;
    }
    curl_easy_reset(curl);
    curl_easy_setopt(curl, CURLOPT_URL, url);
    curl_easy_setopt(curl, CURLOPT_CUSTOMREQUEST, method);
    curl_easy_setopt(curl, CURLOPT_CAINFO, "romfs:/cacert.pem");
    curl_easy_setopt(curl, CURLOPT_NOSIGNAL, 1L);
    curl_easy_setopt(curl, CURLOPT_USERAGENT, "MatrixChat3DS/0.1");
    curl_easy_setopt(curl, CURLOPT_ACCEPT_ENCODING, "");
    curl_easy_setopt(curl, CURLOPT_FOLLOWLOCATION, 1L);
    curl_easy_setopt(curl, CURLOPT_MAXREDIRS, 3L);
    curl_easy_setopt(curl, CURLOPT_CONNECTTIMEOUT, 20L);
    curl_easy_setopt(curl, CURLOPT_TIMEOUT_MS, timeout > 0 ? timeout : 60000L);
    curl_easy_setopt(curl, CURLOPT_WRITEFUNCTION, onBody);
    curl_easy_setopt(curl, CURLOPT_WRITEDATA, &body);
    curl_easy_setopt(curl, CURLOPT_HEADERFUNCTION, onHeader);
    curl_easy_setopt(curl, CURLOPT_XFERINFOFUNCTION, onProgress);
    curl_easy_setopt(curl, CURLOPT_NOPROGRESS, 0L);
    curl_easy_setopt(curl, CURLOPT_BUFFERSIZE, 32768L);

    struct curl_slist* headers = nullptr;
    std::string auth;
    if (token) {
        auth = std::string("Authorization: Bearer ") + token;
        headers = curl_slist_append(headers, auth.c_str());
    }
    if (json_is_string(jbody)) {
        headers = curl_slist_append(headers, "Content-Type: application/json");
        curl_easy_setopt(curl, CURLOPT_POSTFIELDS, json_string_value(jbody));
        curl_easy_setopt(curl, CURLOPT_POSTFIELDSIZE, (long)json_string_length(jbody));
    }
    headers = curl_slist_append(headers, "Accept: application/json");
    curl_easy_setopt(curl, CURLOPT_HTTPHEADER, headers);

    char errbuf[CURL_ERROR_SIZE] = "";
    curl_easy_setopt(curl, CURLOPT_ERRORBUFFER, errbuf);
    CURLcode rc = curl_easy_perform(curl);
    if (rc == CURLE_OK) {
        long code = 0;
        curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, &code);
        status = (int)code;
    } else {
        status = 0;
        body = errbuf[0] ? errbuf : curl_easy_strerror(rc);
        // Never log the URL's query or the token; the path is enough to see what failed.
        std::string path(url);
        size_t q = path.find('?');
        if (q != std::string::npos) path.resize(q);
        logLine("http: %s %s failed: %s", method, path.c_str(), body.c_str());
    }
    curl_slist_free_all(headers);
}

static void laneThread(void* arg) {
    int lane = (int)(intptr_t)arg;
    CURL* curl = curl_easy_init();
    while (!g_stop) {
        char* reqJson;
        {
            Lock l;
            reqJson = mx_poll_request(g_core, lane, nowMs());
        }
        if (!reqJson) {
            if (lane == 1) saveStore(false);
            svcSleepThread(50 * 1000000LL);
            continue;
        }
        json_t* req = json_loads(reqJson, 0, nullptr);
        mx_string_free(reqJson);
        if (!req) continue;
        u32 id = (u32)json_integer_value(json_object_get(req, "id"));
        int status = 0;
        std::string body;
        perform(curl, req, status, body);
        json_decref(req);
        if (g_stop) break;
        {
            Lock l;
            mx_on_response(g_core, id, status, (const uint8_t*)body.data(), body.size(), nowMs());
        }
        // The core wants its state saved after every response: after a sync that brought
        // encryption keys it will not sync again until they are safely on the SD card.
        saveStore(true);
    }
    curl_easy_cleanup(curl);
}

bool start(std::string& whyNot) {
    RecursiveLock_Init(&g_lock);
    LightLock_Init(&g_saveLock);
    g_socBuffer = (u32*)memalign(0x1000, SOC_BUFFER);
    if (!g_socBuffer || R_FAILED(socInit(g_socBuffer, SOC_BUFFER))) {
        whyNot = "The console's network service could not be started.";
        return false;
    }
    curl_global_init(CURL_GLOBAL_DEFAULT);

    std::string saved = readFile(STORE_PATH);
    g_core = mx_new(saved.empty() ? nullptr : saved.c_str());
    if (!g_core) {
        whyNot = "The chat engine could not start.";
        return false;
    }
    g_stop = false;
    s32 prio = 0x30;
    svcGetThreadPriority(&prio, CUR_THREAD_HANDLE);
    for (int lane = 0; lane < 2; lane++) {
        // One step below the screen thread so drawing stays smooth while they work.
        g_threads[lane] = threadCreate(laneThread, (void*)(intptr_t)lane, THREAD_STACK, prio + 1, -2, false);
        if (!g_threads[lane]) {
            whyNot = "Not enough memory to start networking.";
            return false;
        }
    }
    return true;
}

void stop() {
    g_stop = true;
    for (Thread& t : g_threads) {
        if (t) {
            threadJoin(t, U64_MAX);
            threadFree(t);
            t = nullptr;
        }
    }
    if (g_core) {
        saveStore(true);
        mx_free(g_core);
        g_core = nullptr;
    }
    curl_global_cleanup();
    socExit();
    free(g_socBuffer);
    g_socBuffer = nullptr;
}

void command(const std::string& json) {
    if (!g_core) return;
    Lock l;
    mx_command(g_core, json.c_str(), nowMs());
}

bool refresh(Model& model) {
    if (!g_core) return false;
    char* snap;
    {
        Lock l;
        u32 gen = mx_generation(g_core);
        if (gen == g_seenGeneration) return false;
        g_seenGeneration = gen;
        snap = mx_snapshot(g_core);
    }
    if (!snap) return false;
    bool ok = parseSnapshot(snap, model);
    mx_string_free(snap);
    return ok;
}

}  // namespace net
