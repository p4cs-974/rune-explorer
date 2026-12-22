#include <stdint.h>
#include <errno.h>

#ifdef __APPLE__
#include <copyfile.h>
#endif

#ifdef __linux__
#include <sys/ioctl.h>
#ifndef FICLONE
#define FICLONE 0x40049409
#endif
#endif

int32_t rex_ficlone(int32_t dst_fd, int32_t src_fd) {
#ifdef __linux__
    int rc = ioctl(dst_fd, FICLONE, src_fd);
    return rc == 0 ? 0 : (errno != 0 ? errno : 5);
#else
    (void)dst_fd;
    (void)src_fd;
    return 78;
#endif
}

int32_t rex_copy_metadata(const char *from, const char *to) {
#ifdef __APPLE__
    int rc = copyfile(from, to, NULL, COPYFILE_METADATA);
    return rc == 0 ? 0 : (errno != 0 ? errno : 5);
#else
    (void)from;
    (void)to;
    return 38;
#endif
}
