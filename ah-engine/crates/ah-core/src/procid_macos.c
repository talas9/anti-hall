/* The SDK owns kinfo_proc's layout. Keep the Rust boundary to scalar outputs. */
#include <sys/types.h>
#include <sys/sysctl.h>
#include <errno.h>
#include <stdint.h>

int ah_proc_hop(int *mib, unsigned int count, pid_t *ppid, int64_t *sec, int64_t *usec) {
    struct kinfo_proc info = {0};
    size_t len = sizeof(info);
    if (sysctl(mib, count, &info, &len, NULL, 0) != 0) {
        return errno;
    }
    if (len == 0) {
        return ESRCH;
    }
    if (len != sizeof(info)) {
        return EIO;
    }
    *ppid = info.kp_eproc.e_ppid;
    *sec = info.kp_proc.p_starttime.tv_sec;
    *usec = info.kp_proc.p_starttime.tv_usec;
    return 0;
}
