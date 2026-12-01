#include <arpa/inet.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <unistd.h>

int main(int argc, char **argv)
{
    if (argc != 4) { fputs("usage: receiver LOCAL_ADDRESS PORT EXPECTED_PACKETS\n", stderr); return 2; }
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in local = {.sin_family = AF_INET, .sin_port = htons(atoi(argv[2]))};
    if (inet_pton(AF_INET, argv[1], &local.sin_addr) != 1 ||
        bind(fd, (void *)&local, sizeof(local))) { perror("bind"); return 2; }
    struct timeval idle = {.tv_sec = 10};
    if (setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &idle, sizeof(idle))) return 2;
    unsigned count = 0, discontinuities = 0, corrupt = 0, next = 0;
    for (;;) {
        unsigned char bytes[1500];
        ssize_t size = recv(fd, bytes, sizeof(bytes), 0);
        if (size < 0) {
            if (errno == EAGAIN || errno == EWOULDBLOCK) break;
            perror("recv"); return 2;
        }
        count++;
        if (size != 1200) { corrupt++; continue; }
        uint32_t seq;
        memcpy(&seq, bytes, sizeof(seq));
        seq = ntohl(seq);
        discontinuities += seq != next;
        next = seq + 1;
        for (int i = 4; i < size; i++)
            if (bytes[i] != (unsigned char)(seq + i)) { corrupt++; break; }
    }
    printf("packets=%u sequence_breaks=%u corrupt=%u\n", count, discontinuities, corrupt);
    close(fd);
    return count != strtoul(argv[3], NULL, 10) || discontinuities || corrupt;
}
