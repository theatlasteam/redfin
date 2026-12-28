#define _GNU_SOURCE
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <fcntl.h>
#include <unistd.h>
#include <string.h>
#include <stdio.h>
#include <stdarg.h>
#include <errno.h>
#include <stdlib.h>

static int kfd = -1;

static void klog(const char *fmt, ...) {
    char buf[512];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    if (n < 0) return;
    if (kfd < 0) kfd = open("/dev/kmsg", O_WRONLY | O_NOCTTY);
    if (kfd >= 0) { ssize_t w = write(kfd, buf, (size_t)n); (void)w; }
    ssize_t w2 = write(2, buf, (size_t)n); (void)w2;
}

static void trymount(const char *src, const char *tgt, const char *type, unsigned long flags) {
    mkdir(tgt, 0755);
    int r = mount(src, tgt, type, flags, NULL);
    klog("<6>[shim] mount %s on %s: rc=%d errno=%d\n", type, tgt, r, r ? errno : 0);
}

static void node(const char *path, unsigned mode, int maj, int min) {
    struct stat st;
    if (stat(path, &st) == 0) { klog("<6>[shim] %s exists\n", path); return; }
    int r = mknod(path, mode, makedev(maj, min));
    klog("<6>[shim] mknod %s (%d,%d): rc=%d errno=%d\n", path, maj, min, r, r ? errno : 0);
}

int main(void) {
    mkdir("/dev", 0755);
    mkdir("/proc", 0755);
    mkdir("/sys", 0755);
    trymount("proc", "/proc", "proc", MS_NOSUID | MS_NOEXEC | MS_NODEV);
    trymount("sysfs", "/sys", "sysfs", MS_NOSUID | MS_NOEXEC | MS_NODEV);
    trymount("devtmpfs", "/dev", "devtmpfs", MS_NOSUID);
    trymount("configfs", "/sys/kernel/config", "configfs", 0);
    node("/dev/null",    S_IFCHR | 0666, 1, 3);
    node("/dev/zero",    S_IFCHR | 0666, 1, 5);
    node("/dev/full",    S_IFCHR | 0666, 1, 7);
    node("/dev/random",  S_IFCHR | 0666, 1, 8);
    node("/dev/urandom", S_IFCHR | 0666, 1, 9);
    node("/dev/console", S_IFCHR | 0600, 5, 1);
    node("/dev/tty",     S_IFCHR | 0666, 5, 0);
    node("/dev/kmsg",    S_IFCHR | 0600, 1, 11);
    klog("<6>[shim] exec /init.redfin\n");
    char *args[] = { (char *)"/init.redfin", NULL };
    execv("/init.redfin", args);
    klog("<6>[shim] execv failed errno=%d\n", errno);
    for (;;) sleep(5);
}
