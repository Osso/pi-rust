#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <string.h>
#include <sys/inotify.h>
#include <unistd.h>

/* Run only in the isolated watcher probe. Replace a real write notification
 * with the kernel-defined pathless rescan event; leave unrelated fds alone. */
ssize_t read(int fd, void *buffer, size_t count) {
    ssize_t (*real_read)(int, void *, size_t) = dlsym(RTLD_NEXT, "read");
    ssize_t length = real_read(fd, buffer, count);
    if (length < (ssize_t)sizeof(struct inotify_event)) return length;

    char link[64], target[64];
    snprintf(link, sizeof(link), "/proc/self/fd/%d", fd);
    ssize_t size = readlink(link, target, sizeof(target) - 1);
    if (size < 0) return length;
    target[size] = '\0';
    if (strcmp(target, "anon_inode:inotify")) return length;

    for (size_t pos = 0; pos + sizeof(struct inotify_event) <= (size_t)length;) {
        struct inotify_event event;
        memcpy(&event, (char *)buffer + pos, sizeof(event));
        if (event.mask & (IN_MODIFY | IN_CLOSE_WRITE | IN_ATTRIB)) {
            struct inotify_event rescan = {.wd = -1, .mask = IN_Q_OVERFLOW};
            memcpy(buffer, &rescan, sizeof(rescan));
            fprintf(stderr, "theme fixture: filename-less event\n");
            return sizeof(rescan);
        }
        pos += sizeof(event) + event.len;
    }
    return length;
}
