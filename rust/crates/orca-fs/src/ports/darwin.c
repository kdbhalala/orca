#include <libproc.h>
#include <netinet/tcp_fsm.h>
#include <arpa/inet.h>
#include <stdlib.h>

// Keep the SDK's versioned socket union on the C side.
void orca_listeners(int pid, void *ctx, void (*emit)(void *, int, const unsigned char *, unsigned short)) {
    int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, NULL, 0);
    if (bytes <= 0 || bytes > 64 * 1024 * 1024) return;
    bytes += 16 * sizeof(struct proc_fdinfo);
    struct proc_fdinfo *fds = malloc(bytes);
    if (!fds) return;
    int filled = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, bytes);
    for (int i = 0; i < filled / (int)sizeof(*fds); ++i) {
        if (fds[i].proc_fdtype != PROX_FDTYPE_SOCKET) continue;
        struct socket_fdinfo info;
        if (proc_pidfdinfo(pid, fds[i].proc_fd, PROC_PIDFDSOCKETINFO, &info, sizeof(info)) != sizeof(info)
            || info.psi.soi_kind != SOCKINFO_TCP) continue;
        struct tcp_sockinfo *tcp = &info.psi.soi_proto.pri_tcp;
        if (tcp->tcpsi_state != TCPS_LISTEN) continue;
        struct in_sockinfo *inet = &tcp->tcpsi_ini;
        int v4 = inet->insi_vflag & INI_IPV4;
        const void *addr = v4 ? (void *)&inet->insi_laddr.ina_46.i46a_addr4 : (void *)&inet->insi_laddr.ina_6;
        emit(ctx, v4, addr, ntohs(inet->insi_lport));
    }
    free(fds);
}
