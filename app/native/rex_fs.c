#include <stdint.h>
#include <stddef.h>
#include <errno.h>

#ifdef __APPLE__
#include <copyfile.h>
#include <sys/xattr.h>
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

int64_t rex_getxattr_size(const char *path, const char *name, int32_t nofollow) {
#ifdef __APPLE__
    ssize_t rc = getxattr(path, name, NULL, 0, 0, nofollow != 0 ? XATTR_NOFOLLOW : 0);
    return rc < 0 ? -1 : (int64_t)rc;
#else
    (void)path;
    (void)name;
    (void)nofollow;
    return -1;
#endif
}
