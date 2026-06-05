#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <inttypes.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void
die(const char *what)
{

	fprintf(stderr, "%s: %s\n", what, strerror(errno));
	exit(1);
}

static void
usage(void)
{

	fprintf(stderr, "usage: bench <rounds> <sleep_us>\n");
	exit(2);
}

static uint64_t
parse_u64(const char *s)
{
	char *end;
	unsigned long long v;

	v = strtoull(s, &end, 10);
	if (*s == '\0' || *end != '\0')
		usage();
	return ((uint64_t)v);
}

static void
write_byte(int fd, unsigned char value)
{
	ssize_t n;

	n = write(fd, &value, 1);
	if (n < 0)
		die("write");
	if (n != 1) {
		fprintf(stderr, "short write\n");
		exit(1);
	}
}

static unsigned char
read_byte(int fd)
{
	unsigned char value;
	ssize_t n;

	n = read(fd, &value, 1);
	if (n < 0)
		die("read");
	if (n != 1) {
		fprintf(stderr, "unexpected EOF\n");
		exit(1);
	}
	return (value);
}

static void
sleep_once(uint64_t sleep_us)
{
	struct timespec ts;

	ts.tv_sec = (time_t)(sleep_us / 1000000ULL);
	ts.tv_nsec = (long)((sleep_us % 1000000ULL) * 1000ULL);
	if (nanosleep(&ts, NULL) != 0)
		die("nanosleep");
}

int
main(int argc, char **argv)
{
	struct pollfd pfd;
	int pipefd[2];
	int status;
	pid_t child;
	uint64_t checksum;
	uint64_t i;
	uint64_t rounds;
	uint64_t sleep_us;
	unsigned char byte;

	if (argc != 3)
		usage();

	rounds = parse_u64(argv[1]);
	sleep_us = parse_u64(argv[2]);
	if (rounds == 0)
		usage();

	if (pipe(pipefd) != 0)
		die("pipe");

	child = fork();
	if (child < 0)
		die("fork");

	if (child == 0) {
		if (close(pipefd[0]) != 0)
			die("close read end");
		for (i = 0; i < rounds; i++) {
			sleep_once(sleep_us);
			write_byte(pipefd[1], (unsigned char)(i & 0xff));
		}
		if (close(pipefd[1]) != 0)
			die("close write end");
		return (0);
	}

	if (close(pipefd[1]) != 0)
		die("close write end");

	pfd.fd = pipefd[0];
	pfd.events = POLLIN;
	checksum = 0;
	for (i = 0; i < rounds; i++) {
		if (poll(&pfd, 1, 30000) <= 0) {
			fprintf(stderr, "poll timeout at round %" PRIu64 "\n", i);
			exit(1);
		}
		byte = read_byte(pipefd[0]);
		checksum ^= ((uint64_t)byte << ((i & 7) * 8)) + i;
	}

	if (close(pipefd[0]) != 0)
		die("close read end");
	if (waitpid(child, &status, 0) < 0)
		die("waitpid");
	if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
		fprintf(stderr, "child failed\n");
		return (1);
	}

	printf("DIRECTOR_PERF_RESULT mode=wait rounds=%" PRIu64
	    " sleep_us=%" PRIu64 " checksum=%" PRIu64 "\n",
	    rounds, sleep_us, checksum);
	return (0);
}
