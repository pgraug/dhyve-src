#define _GNU_SOURCE

#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int
main(int argc, char **argv)
{
	const char *id;
	const char *path;
	volatile int sink;
	int busy;
	int count;
	int fd;
	int i;
	int j;
	char buf[32];

	if (argc < 5) {
		fprintf(stderr,
		    "usage: race_writer <id> <path> <count> <busy>\n");
		return (1);
	}

	id = argv[1];
	path = argv[2];
	count = atoi(argv[3]);
	busy = atoi(argv[4]);
	sink = 0;

	fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0644);
	if (fd < 0) {
		perror("open");
		return (1);
	}

	for (i = 0; i < count; i++) {
		(void)snprintf(buf, sizeof(buf), "%s%03d\n", id, i);
		if (write(fd, buf, strlen(buf)) < 0) {
			perror("write");
			close(fd);
			return (1);
		}

		for (j = 0; j < busy; j++)
			sink = j * 7;
	}

	close(fd);
	(void)sink;
	return (0);
}
