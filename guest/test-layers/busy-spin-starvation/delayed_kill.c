#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static void
die(const char *what)
{

	fprintf(stderr, "%s: %s\n", what, strerror(errno));
	exit(1);
}

int
main(int argc, char **argv)
{
	struct timespec ts;
	char *end;
	long ms;
	long pid;

	if (argc != 3) {
		fprintf(stderr, "usage: delayed_kill <pid> <ms>\n");
		return (2);
	}

	pid = strtol(argv[1], &end, 10);
	if (*end != '\0' || pid <= 0) {
		fprintf(stderr, "invalid pid\n");
		return (2);
	}

	ms = strtol(argv[2], &end, 10);
	if (*end != '\0' || ms < 0) {
		fprintf(stderr, "invalid ms\n");
		return (2);
	}

	ts.tv_sec = ms / 1000;
	ts.tv_nsec = (ms % 1000) * 1000000L;
	if (nanosleep(&ts, NULL) != 0)
		die("nanosleep");

	if (kill((pid_t)pid, SIGKILL) != 0 && errno != ESRCH)
		die("kill");

	return (0);
}
