#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/uio.h>
#include <unistd.h>

/* Only selected real artifact descriptors are affected, never protocol pipes. */
static _Atomic int synced_descriptor = -1;
static _Atomic int write_descriptor = -1;
static int matches_path(const char *path) {
    const char *needle = getenv("PI_BASH_SPILL_PATH");
    if (!needle) return 0;
    return getenv("PI_BASH_SPILL_EXACT") ? !strcmp(path, needle) : strstr(path, needle) != NULL;
}
static int matches_descriptor(int fd) {
    struct stat status;
    if (fstat(fd, &status) || (!S_ISREG(status.st_mode) && !S_ISDIR(status.st_mode))) return 0;
    char link[64], path[4096];
    snprintf(link, sizeof(link), "/proc/self/fd/%d", fd);
    ssize_t length = readlink(link, path, sizeof(path) - 1);
    if (length < 0) return 0;
    path[length] = 0;
    return matches_path(path);
}
static int requests_fault(const char *kind, int fd) {
    const char *wanted = getenv("PI_BASH_SPILL_FAIL");
    if (!wanted) return 0;
    if (!strcmp(wanted, kind)) return 1;
    if (!strcmp(wanted, "write-close")) return !strcmp(kind, "write") || !strcmp(kind, "close");
    if (!strcmp(wanted, "fsync-close")) return !strcmp(kind, "fsync") || (!strcmp(kind, "close") && fd == synced_descriptor);
    return !strcmp(wanted, "close-after-sync") && !strcmp(kind, "close") && fd == synced_descriptor;
}
static int descriptor_fault(int fd, const char *kind) {
    return requests_fault(kind, fd) && matches_descriptor(fd);
}
ssize_t write(int fd, const void *data, size_t size) {
    if (matches_descriptor(fd)) write_descriptor = fd;
    if (descriptor_fault(fd, "write")) { errno = EIO; return -1; }
    ssize_t (*real)(int, const void *, size_t) = dlsym(RTLD_NEXT, "write");
    return real(fd, data, size);
}
ssize_t writev(int fd, const struct iovec *data, int count) {
    if (matches_descriptor(fd)) write_descriptor = fd;
    if (descriptor_fault(fd, "write")) { errno = EIO; return -1; }
    ssize_t (*real)(int, const struct iovec *, int) = dlsym(RTLD_NEXT, "writev");
    return real(fd, data, count);
}
int fsync(int fd) {
    int match = matches_descriptor(fd);
    if (match) synced_descriptor = fd;
    /* The Bash writer closes its write fd and reopens read-only for sync.
     * Secret persistence syncs its original write fd, so it does not opt in. */
    if (match && getenv("PI_ATOMIC_REQUIRE_CLOSED_WRITE") &&
        (write_descriptor >= 0 || (fcntl(fd, F_GETFL) & O_ACCMODE) != O_RDONLY)) {
        errno = EINVAL;
        return -1;
    }
    if (descriptor_fault(fd, "fsync")) { errno = EIO; return -1; }
    int (*real)(int) = dlsym(RTLD_NEXT, "fsync");
    return real(fd);
}
int rename(const char *from, const char *to) {
    if (requests_fault("rename", -1) && matches_path(from)) { errno = EIO; return -1; }
    int (*real)(const char *, const char *) = dlsym(RTLD_NEXT, "rename");
    return real(from, to);
}
int close(int fd) {
    int fail = descriptor_fault(fd, "close");
    int (*real)(int) = dlsym(RTLD_NEXT, "close");
    int result = real(fd);
    if (fd == synced_descriptor) synced_descriptor = -1;
    if (fd == write_descriptor) write_descriptor = -1;
    if (fail && !result) { errno = EBADF; return -1; }
    return result;
}

