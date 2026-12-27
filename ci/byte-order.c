/* Prints the byte order it runs with, so the big-endian workflow
   (dgtlrift/cddlc#496) shows it is testing what it means to. */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    uint32_t x = 0x01020304;
    unsigned char b[4];
    memcpy(b, &x, sizeof b);
    if (b[0] == 0x01) { puts("big-endian"); return 0; }
    puts("little-endian");
    return 1;
}
