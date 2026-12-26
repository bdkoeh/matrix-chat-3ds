// Glue the Rust standard library expects from the system but the 3DS C library lacks.
#include <3ds.h>
#include <errno.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <stdio.h>
#include <stdarg.h>
#include <sys/iosupport.h>

static bool s_ps = false, s_sslc = false;

// Appends one line to sdmc:/3ds/matrix-chat-3ds/log.txt. Slow on purpose (opens and closes each
// time) so the last line survives a crash.
void logLine(const char* fmt, ...) {
    FILE* f = fopen("sdmc:/3ds/matrix-chat-3ds/log.txt", "a");
    if (!f) return;
    va_list ap;
    va_start(ap, fmt);
    vfprintf(f, fmt, ap);
    va_end(ap);
    fputc('\n', f);
    fclose(f);
}

// Anything printed to the standard output or error streams (Rust's fatal errors, library
// warnings) goes to the log file, since the 3DS has no console to show it.
static ssize_t stdWrite(struct _reent* r, void* fd, const char* ptr, size_t len) {
    (void)r; (void)fd;
    logLine("%.*s", (int)len, ptr);
    return (ssize_t)len;
}
static const devoptab_t s_stdDev = {.name = "log", .write_r = stdWrite};

void platformInit(void) {
    devoptab_list[STD_OUT] = &s_stdDev;
    devoptab_list[STD_ERR] = &s_stdDev;
    mkdir("sdmc:/3ds", 0777);
    mkdir("sdmc:/3ds/matrix-chat-3ds", 0777);
    remove("sdmc:/3ds/matrix-chat-3ds/log.txt");
    s_ps = R_SUCCEEDED(psInit());
    if (!s_ps) s_sslc = R_SUCCEEDED(sslcInit(0));
    logLine("platformInit ps=%d sslc=%d", s_ps, s_sslc);
}

void platformExit(void) {
    if (s_ps) psExit();
    if (s_sslc) sslcExit();
}

// Secure random bytes from the console's own generator. Every encryption key comes from
// here, so it fails loudly (returns -1) instead of handing back weak randomness.
ssize_t getrandom(void* buf, size_t len, unsigned int flags) {
    (void)flags;
    Result rc = -1;
    if (s_ps) rc = PS_GenerateRandomBytes(buf, len);
    else if (s_sslc) rc = sslcGenerateRandomData(buf, len);
    if (R_FAILED(rc)) {
        logLine("getrandom failed rc=%08lx", (unsigned long)rc);
        errno = EIO;
        return -1;
    }
    return (ssize_t)len;
}

// Linked in place of the C library version (see --wrap in the Makefile).
// The 3DS never forks, so registering fork handlers always "succeeds". The C library's own
// version reports "not supported", which makes Rust's random number generator give up.
int __wrap_pthread_atfork(void (*prepare)(void), void (*parent)(void), void (*child)(void)) {
    (void)prepare; (void)parent; (void)child;
    return 0;
}

// Main thread stack. The default (32 KB) is too small for the encryption code.
u32 __stacksize__ = 512 * 1024;

// Per-thread storage slots ("pthread keys"). The C library's versions report "not
// supported", and Rust's standard library needs them for its thread-local data. These are
// linked in their place (see --wrap in the Makefile). Destructors are recorded but not run
// at thread exit; the app keeps its few threads alive for its whole life.
#include <pthread.h>
#define MAX_KEYS 64
static void (*s_keyDtor[MAX_KEYS])(void*);
static bool s_keyUsed[MAX_KEYS];
static LightLock s_keyLock = 1;  // 1 = unlocked
static __thread void* t_keyValue[MAX_KEYS];

int __wrap_pthread_key_create(pthread_key_t* key, void (*dtor)(void*)) {
    LightLock_Lock(&s_keyLock);
    for (int i = 0; i < MAX_KEYS; i++) {
        if (!s_keyUsed[i]) {
            s_keyUsed[i] = true;
            s_keyDtor[i] = dtor;
            LightLock_Unlock(&s_keyLock);
            *key = (pthread_key_t)i;
            return 0;
        }
    }
    LightLock_Unlock(&s_keyLock);
    return EAGAIN;
}

int __wrap_pthread_key_delete(pthread_key_t key) {
    if ((unsigned)key >= MAX_KEYS) return EINVAL;
    s_keyUsed[key] = false;
    s_keyDtor[key] = NULL;
    return 0;
}

void* __wrap_pthread_getspecific(pthread_key_t key) {
    return (unsigned)key < MAX_KEYS ? t_keyValue[key] : NULL;
}

int __wrap_pthread_setspecific(pthread_key_t key, const void* value) {
    if ((unsigned)key >= MAX_KEYS) return EINVAL;
    t_keyValue[key] = (void*)value;
    return 0;
}
