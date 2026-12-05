/* Test-only fault injection for Bash executor spill files. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int spill_fault(int fd, const char *operation) {
    const char *mode = getenv("PI_TEST_BASH_SPILL_FAULT");
    if (!mode || strcmp(mode, operation)) return 0;
    char link[64], path[4096];
    snprintf(link, sizeof(link), "/proc/self/fd/%d", fd);
    ssize_t length = readlink(link, path, sizeof(path) - 1);
    if (length < 0) return 0;
    path[length] = '\0';
    return strstr(path, "/pi-bash-") != NULL;
}

ssize_t write(int fd, const void *buffer, size_t size) {
    if (spill_fault(fd, "write")) {
        errno = EIO;
        return -1;
    }
    ssize_t (*real_write)(int, const void *, size_t) = dlsym(RTLD_NEXT, "write");
    return real_write(fd, buffer, size);
}

int close(int fd) {
    int fail = spill_fault(fd, "close");
    int (*real_close)(int) = dlsym(RTLD_NEXT, "close");
    int result = real_close(fd);
    if (fail && result == 0) {
        errno = EBADF;
        return -1;
    }
    return result;
}
