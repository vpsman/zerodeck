#include <stdint.h>
#include <stdlib.h>
#include <string.h>
int main(void) {
    size_t bytes = 8 * 1024 * 1024;
    char *a = malloc(bytes), *b = malloc(bytes);
    if (!a || !b) return 1;
    memset(a, 0x5a, bytes);
    for (;;) {
        memcpy(b, a, bytes);
        __asm__ volatile("" : : "r"(b) : "memory");
        char *tmp = a; a = b; b = tmp;
    }
}
