/* gcc -Os -s -nostartfiles -fno-asynchronous-unwind-tables -Wl,-z,noseparate-code,--build-id=none,--hash-style=gnu -o asks_for_newer_glibc asks_for_newer_glibc.c */
unsigned long strlcpy(char *to, const char *from, unsigned long size);
void _exit(int status);

void _start(void) {
    char to[2];
    _exit((int)strlcpy(to, "", sizeof to));
}
