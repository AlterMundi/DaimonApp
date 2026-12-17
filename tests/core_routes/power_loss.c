/* Preloaded into an adapter: beside each journal it renames, keeps in
 * "<journal>.lost" what a loss of power would bring back, until the new
 * content and then its name are on the disk. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <limits.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static char synced[PATH_MAX], renamed[PATH_MAX], lost[PATH_MAX + 8];
static int whole;

static int journal(const char *path) {
    const char *name = strrchr(path, '/');
    size_t n = strlen(path);
    return name && !strncmp(name, "/adapter-", 9) && n > 5 && !strcmp(path + n - 5, ".json");
}

int rename(const char *from, const char *to) {
    int (*next)(const char *, const char *) = dlsym(RTLD_NEXT, "rename");
    if (journal(to)) {
        snprintf(lost, sizeof lost, "%s.lost", to);
        if (access(lost, F_OK)) {
            FILE *in = fopen(to, "r"), *out = fopen(lost, "w");
            for (int c; in && out && (c = getc(in)) != EOF;) putc(c, out);
            if (in) fclose(in);
            if (out) fclose(out);
        }
        snprintf(renamed, sizeof renamed, "%s", to);
        whole = !strcmp(from, synced);
        synced[0] = 0;
    }
    return next(from, to);
}

static void on_disk(int fd) {
    char link[64], path[PATH_MAX];
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t n = readlink(link, path, sizeof path - 1);
    if (n < 0) return;
    path[n] = 0;
    if (whole && !strncmp(path, renamed, n) && strrchr(renamed, '/') == renamed + n)
        unlink(lost);
    else
        strcpy(synced, path);
}

int fsync(int fd) {
    int (*next)(int) = dlsym(RTLD_NEXT, "fsync");
    int failed = next(fd);
    if (!failed) on_disk(fd);
    return failed;
}

int fdatasync(int fd) {
    int (*next)(int) = dlsym(RTLD_NEXT, "fdatasync");
    int failed = next(fd);
    if (!failed) on_disk(fd);
    return failed;
}
