#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void
die(const char *what)
{

	fprintf(stderr, "%s: %s\n", what, strerror(errno));
	exit(1);
}

int
main(int argc, char **argv)
{
	const char *message;
	int count;
	int i;
	char *end;

	if (argc < 2 || argc > 3) {
		fprintf(stderr, "usage: payload <count> [message]\n");
		return (2);
	}

	count = (int)strtol(argv[1], &end, 10);
	if (*end != '\0' || count <= 0) {
		fprintf(stderr, "invalid count\n");
		return (2);
	}

	message = getenv("PAYLOAD_MESSAGE");
	if (message == NULL || message[0] == '\0')
		message = argv[2] != NULL ? argv[2] : "tick";

	for (i = 0; i < count; i++) {
		if (printf("container-smoke: %s %d/%d\n", message, i + 1,
		    count) < 0)
			die("printf");
		if (fflush(stdout) != 0)
			die("fflush");
		if (i < count - 1) {
			if (sleep(1) != 0)
				die("sleep");
		}
	}

	return (0);
}
