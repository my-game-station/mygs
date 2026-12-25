// What the Vulkan layer and the OpenGL reporter share. Include after defining _GNU_SOURCE.
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

// Launcher processes whose own window is not the game.
static bool comm_blocked(void) {
	static const char* const blocked[] = {"steam",         "steamwebhelper", "gameoverlayui", "gamescope",
	                                      "gamescopereaper", "reaper",       "pv-bwrap",      "vrwebhelper",
	                                      "vrcompositor",    "vrserver",     "bwrap",         "srt-bwrap",
	                                      NULL};
	FILE* f = fopen("/proc/self/comm", "r");
	if (!f) return false;
	char comm[64] = {0};
	if (fgets(comm, sizeof comm, f)) comm[strcspn(comm, "\n")] = 0;
	fclose(f);
	for (int i = 0; blocked[i]; i++)
		if (strcmp(comm, blocked[i]) == 0) return true;
	return false;
}

// The program that draws, so the host can tell a game from its launcher: the last part of
// argv[0], which Wine sets to the Windows path of the .exe. Read at each write, since Wine
// renames the process after this library is loaded.
static void program_name(char* out, size_t size) {
	out[0] = 0;
	int fd = open("/proc/self/cmdline", O_RDONLY | O_CLOEXEC);
	if (fd < 0) return;
	char buf[1024];
	ssize_t n = read(fd, buf, sizeof buf - 1);
	close(fd);
	if (n <= 0) return;
	buf[n] = 0;
	const char* name = buf;
	for (const char* p = buf; *p; p++)
		if (*p == '/' || *p == '\\') name = p + 1;
	size_t i = 0;
	for (; name[i] && i + 1 < size; i++) out[i] = (unsigned char)name[i] < 0x20 ? '?' : name[i];
	out[i] = 0;
}

// Atomically replaces `path` with "W H" and the program; `api` keeps the two writers'
// temporary files apart. False when the report was not written.
static bool write_report(const char* path, const char* api, uint32_t w, uint32_t h) {
	char tmp[4128], line[320], program[256];
	program_name(program, sizeof program);
	snprintf(tmp, sizeof tmp, "%s.%s.%ld", path, api, (long)getpid());
	int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC | O_NOFOLLOW, 0600);
	if (fd < 0) return false;
	int  n  = snprintf(line, sizeof line, "%u %u\n%s\n", w, h, program);
	bool ok = write(fd, line, (size_t)n) == n;
	close(fd);
	if (ok && rename(tmp, path) == 0) return true;
	unlink(tmp);
	return false;
}
