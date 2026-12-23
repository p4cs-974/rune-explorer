#define _POSIX_C_SOURCE 200809L
#define _DEFAULT_SOURCE 1
/*
 * Thin C shim over the system zlib ABI for streaming raw DEFLATE and local-time
 * DOS timestamps. zlib headers are not installed on every target, so the stable
 * z_stream layout and prototypes are declared here; the functions are linked
 * from the system libz (libz.so.1 on Linux, libz on macOS).
 */
#include <dlfcn.h>
#include <errno.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>

typedef unsigned char Bytef;
typedef unsigned int uInt;
typedef unsigned long uLong;
typedef void *voidpf;

typedef struct rex_z_stream {
    const Bytef *next_in;
    uInt avail_in;
    uLong total_in;
    Bytef *next_out;
    uInt avail_out;
    uLong total_out;
    const char *msg;
    void *state;
    voidpf (*zalloc)(voidpf, uInt, uInt);
    void (*zfree)(voidpf, voidpf);
    voidpf opaque;
    int data_type;
    uLong adler;
    uLong reserved;
} rex_z_stream;

typedef const char *(*rex_zlib_version_fn)(void);
typedef int (*rex_deflate_init2_fn)(rex_z_stream *, int, int, int, int, int, const char *, int);
typedef int (*rex_deflate_fn)(rex_z_stream *, int);
typedef int (*rex_deflate_end_fn)(rex_z_stream *);
typedef int (*rex_inflate_init2_fn)(rex_z_stream *, int, const char *, int);
typedef int (*rex_inflate_fn)(rex_z_stream *, int);
typedef int (*rex_inflate_end_fn)(rex_z_stream *);

static void *rex_zlib_handle = NULL;
static rex_zlib_version_fn rex_zlib_version = NULL;
static rex_deflate_init2_fn rex_deflate_init2 = NULL;
static rex_deflate_fn rex_deflate = NULL;
static rex_deflate_end_fn rex_deflate_end = NULL;
static rex_inflate_init2_fn rex_inflate_init2 = NULL;
static rex_inflate_fn rex_inflate = NULL;
static rex_inflate_end_fn rex_inflate_end = NULL;

/* Load the system zlib once before any worker thread can ask for a codec. */
__attribute__((constructor))
static void rex_zip_load_zlib(void) {
    if (rex_zlib_handle != NULL) { return; }
    void *h = NULL;
#ifdef __APPLE__
    h = dlopen("libz.1.dylib", RTLD_LAZY | RTLD_LOCAL);
    if (h == NULL) { h = dlopen("/usr/lib/libz.1.dylib", RTLD_LAZY | RTLD_LOCAL); }
    if (h == NULL) { h = dlopen("/usr/lib/libz.dylib", RTLD_LAZY | RTLD_LOCAL); }
    if (h == NULL) { h = dlopen("libz.dylib", RTLD_LAZY | RTLD_LOCAL); }
#else
    h = dlopen("libz.so.1", RTLD_LAZY | RTLD_LOCAL);
    if (h == NULL) { h = dlopen("libz.so", RTLD_LAZY | RTLD_LOCAL); }
#endif
    if (h == NULL) { return; }
    rex_zlib_version = (rex_zlib_version_fn)dlsym(h, "zlibVersion");
    rex_deflate_init2 = (rex_deflate_init2_fn)dlsym(h, "deflateInit2_");
    rex_deflate = (rex_deflate_fn)dlsym(h, "deflate");
    rex_deflate_end = (rex_deflate_end_fn)dlsym(h, "deflateEnd");
    rex_inflate_init2 = (rex_inflate_init2_fn)dlsym(h, "inflateInit2_");
    rex_inflate = (rex_inflate_fn)dlsym(h, "inflate");
    rex_inflate_end = (rex_inflate_end_fn)dlsym(h, "inflateEnd");
    if (rex_zlib_version == NULL || rex_deflate_init2 == NULL || rex_deflate == NULL ||
        rex_deflate_end == NULL || rex_inflate_init2 == NULL || rex_inflate == NULL ||
        rex_inflate_end == NULL) {
        dlclose(h);
        rex_zlib_version = NULL; rex_deflate_init2 = NULL; rex_deflate = NULL;
        rex_deflate_end = NULL; rex_inflate_init2 = NULL; rex_inflate = NULL;
        rex_inflate_end = NULL;
        return;
    }
    rex_zlib_handle = h;
}

#define REX_ZIP_NO_FLUSH 0
#define REX_ZIP_FINISH 4
#define REX_ZIP_OK 0
#define REX_ZIP_STREAM_END 1
#define REX_ZIP_BUF_ERROR (-5)

typedef struct RexZipCodec {
    rex_z_stream z;
    int ended;
} RexZipCodec;

static uint64_t rex_zip_pack(size_t in_len, size_t in_left, size_t out_len, size_t out_left) {
    uint64_t used_in = (uint64_t)(in_len - in_left) & 0xffffffffu;
    uint64_t used_out = (uint64_t)(out_len - out_left) & 0xffffffffu;
    return (used_in << 32) | used_out;
}

uint64_t rex_zip_deflate_new(int32_t level) {
    if (rex_zlib_handle == NULL) { return 0; }
    RexZipCodec *c = (RexZipCodec *)calloc(1, sizeof(RexZipCodec));
    if (c == NULL) { return 0; }
    if (level < 0) { level = 0; }
    if (level > 9) { level = 9; }
    int rc = rex_deflate_init2(&c->z, (int)level, 8, -15, 8, 0,
                               rex_zlib_version(), (int)sizeof(rex_z_stream));
    if (rc != REX_ZIP_OK) {
        free(c);
        return 0;
    }
    return (uint64_t)(uintptr_t)c;
}

int64_t rex_zip_deflate_update(uint64_t handle, const uint8_t *input, size_t input_len,
                               int32_t finish, uint8_t *output, size_t output_len) {
    RexZipCodec *c = (RexZipCodec *)(uintptr_t)handle;
    if (c == NULL || input_len > 0xffffffffu || output_len > 0xffffffffu) { return -1; }
    c->z.next_in = input_len > 0 ? input : NULL;
    c->z.avail_in = (uInt)input_len;
    c->z.next_out = output_len > 0 ? output : NULL;
    c->z.avail_out = (uInt)output_len;
    int rc = rex_deflate(&c->z, finish != 0 ? REX_ZIP_FINISH : REX_ZIP_NO_FLUSH);
    if (rc == REX_ZIP_STREAM_END) {
        c->ended = 1;
    } else if (rc != REX_ZIP_OK && rc != REX_ZIP_BUF_ERROR) {
        return (int64_t)rc;
    }
    return (int64_t)rex_zip_pack(input_len, (size_t)c->z.avail_in,
                                 output_len, (size_t)c->z.avail_out);
}

int32_t rex_zip_deflate_ended(uint64_t handle) {
    RexZipCodec *c = (RexZipCodec *)(uintptr_t)handle;
    return c != NULL ? c->ended : 0;
}

void rex_zip_deflate_free(uint64_t handle) {
    RexZipCodec *c = (RexZipCodec *)(uintptr_t)handle;
    if (c == NULL) { return; }
    rex_deflate_end(&c->z);
    free(c);
}

uint64_t rex_zip_inflate_new(void) {
    if (rex_zlib_handle == NULL) { return 0; }
    RexZipCodec *c = (RexZipCodec *)calloc(1, sizeof(RexZipCodec));
    if (c == NULL) { return 0; }
    int rc = rex_inflate_init2(&c->z, -15, rex_zlib_version(), (int)sizeof(rex_z_stream));
    if (rc != REX_ZIP_OK) {
        free(c);
        return 0;
    }
    return (uint64_t)(uintptr_t)c;
}

int64_t rex_zip_inflate_update(uint64_t handle, const uint8_t *input, size_t input_len,
                               uint8_t *output, size_t output_len) {
    RexZipCodec *c = (RexZipCodec *)(uintptr_t)handle;
    if (c == NULL || input_len > 0xffffffffu || output_len > 0xffffffffu) { return -1; }
    c->z.next_in = input_len > 0 ? input : NULL;
    c->z.avail_in = (uInt)input_len;
    c->z.next_out = output_len > 0 ? output : NULL;
    c->z.avail_out = (uInt)output_len;
    int rc = rex_inflate(&c->z, REX_ZIP_NO_FLUSH);
    if (rc == REX_ZIP_STREAM_END) {
        c->ended = 1;
    } else if (rc != REX_ZIP_OK && rc != REX_ZIP_BUF_ERROR) {
        return (int64_t)rc;
    }
    return (int64_t)rex_zip_pack(input_len, (size_t)c->z.avail_in,
                                 output_len, (size_t)c->z.avail_out);
}

int32_t rex_zip_inflate_ended(uint64_t handle) {
    RexZipCodec *c = (RexZipCodec *)(uintptr_t)handle;
    return c != NULL ? c->ended : 0;
}

void rex_zip_inflate_free(uint64_t handle) {
    RexZipCodec *c = (RexZipCodec *)(uintptr_t)handle;
    if (c == NULL) { return; }
    rex_inflate_end(&c->z);
    free(c);
}

/* Local-time Unix seconds to packed DOS date/time: date << 16 | time, or 0 when out of range. */
uint64_t rex_zip_unix_to_dos(int64_t unix_secs) {
    time_t t = (time_t)unix_secs;
    struct tm tm;
    memset(&tm, 0, sizeof(tm));
    if (localtime_r(&t, &tm) == NULL) { return 0; }
    int year = tm.tm_year + 1900;
    if (year < 1980 || year > 2107 || tm.tm_mon < 0 || tm.tm_mon > 11 ||
        tm.tm_mday < 1 || tm.tm_mday > 31 || tm.tm_hour < 0 || tm.tm_hour > 23 ||
        tm.tm_min < 0 || tm.tm_min > 59 || tm.tm_sec < 0 || tm.tm_sec > 60) {
        return 0;
    }
    uint64_t date = (uint64_t)(((year - 1980) << 9) | ((tm.tm_mon + 1) << 5) | tm.tm_mday);
    uint64_t time = (uint64_t)((tm.tm_hour << 11) | (tm.tm_min << 5) | (tm.tm_sec >> 1));
    return (date << 16) | time;
}

/* Packed DOS date/time in local time to Unix seconds, or -1. */
int64_t rex_zip_dos_to_unix(uint32_t date, uint32_t time) {
    int year = 1980 + (int)((date >> 9) & 0x7fu);
    int month = (int)((date >> 5) & 0x0fu);
    int day = (int)(date & 0x1fu);
    int hour = (int)((time >> 11) & 0x1fu);
    int minute = (int)((time >> 5) & 0x3fu);
    int sec = (int)((time & 0x1fu) * 2u);
    if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59 || sec > 60) {
        return -1;
    }
    struct tm tm;
    memset(&tm, 0, sizeof(tm));
    tm.tm_year = year - 1900;
    tm.tm_mon = month - 1;
    tm.tm_mday = day;
    tm.tm_hour = hour;
    tm.tm_min = minute;
    tm.tm_sec = sec;
    tm.tm_isdst = -1;
    time_t t = mktime(&tm);
    if (t == (time_t)-1) { return -1; }
    return (int64_t)t;
}

int64_t rex_zip_pwrite(int32_t fd, const uint8_t *data, size_t len, uint64_t offset) {
    size_t done = 0;
    while (done < len) {
        ssize_t n = pwrite((int)fd, data + done, len - done, (off_t)(offset + (uint64_t)done));
        if (n < 0) {
            if (errno == EINTR) { continue; }
            return -(int64_t)errno;
        }
        if (n == 0) { return -(int64_t)EIO; }
        done += (size_t)n;
    }
    return (int64_t)done;
}
