#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <sys/random.h>

/* Observe the real OS randomness used by the isolated spill-name probe. */
ssize_t getrandom(void *buffer, size_t length, unsigned int flags) {
    ssize_t (*real_getrandom)(void *, size_t, unsigned int) = dlsym(RTLD_NEXT, "getrandom");
    ssize_t result = real_getrandom(buffer, length, flags);
    if (length == 8 && result == 8) {
        const unsigned char *bytes = buffer;
        char hex[17];
        for (size_t i = 0; i < 8; ++i) snprintf(hex + i * 2, 3, "%02x", (unsigned int)bytes[i]);
        fprintf(stderr, "accumulator entropy: %s\n", hex);
    }
    return result;
}
