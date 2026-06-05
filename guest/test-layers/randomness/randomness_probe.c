#define _GNU_SOURCE

#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>

#define SAMPLE_LEN 32

static uint64_t
fnv1a64(const uint8_t *buf, size_t len)
{
	uint64_t hash;
	size_t i;

	hash = 1469598103934665603ULL;
	for (i = 0; i < len; i++) {
		hash ^= buf[i];
		hash *= 1099511628211ULL;
	}
	return (hash);
}

static void
die(const char *msg)
{
	perror(msg);
	exit(1);
}

static uint64_t
sample_getrandom(void)
{
	uint8_t buf[SAMPLE_LEN];
	ssize_t n;

	n = getrandom(buf, sizeof(buf), 0);
	if (n < 0)
		die("getrandom");
	if ((size_t)n != sizeof(buf)) {
		fprintf(stderr, "short getrandom read: %zd\n", n);
		exit(1);
	}
	return (fnv1a64(buf, sizeof(buf)));
}

static uint64_t
sample_urandom(void)
{
	uint8_t buf[SAMPLE_LEN];
	ssize_t n;
	int fd;

	fd = open("/dev/urandom", O_RDONLY);
	if (fd < 0)
		die("open /dev/urandom");
	n = read(fd, buf, sizeof(buf));
	if (n < 0)
		die("read /dev/urandom");
	if ((size_t)n != sizeof(buf)) {
		fprintf(stderr, "short urandom read: %zd\n", n);
		close(fd);
		exit(1);
	}
	close(fd);
	return (fnv1a64(buf, sizeof(buf)));
}

static uint64_t
sample_mixed(uint64_t a, uint64_t b)
{
	uint8_t buf[sizeof(a) + sizeof(b)];

	memcpy(buf, &a, sizeof(a));
	memcpy(buf + sizeof(a), &b, sizeof(b));
	return (fnv1a64(buf, sizeof(buf)));
}

static uint64_t
sample_unix_socket_roundtrip(const char *phase)
{
	struct sockaddr_un addr;
	char path[108];
	uint8_t buf[32];
	ssize_t n;
	int listen_fd, client_fd, server_fd;
	pid_t pid;

	(void)snprintf(path, sizeof(path), "/tmp/randomness-%s.sock", phase);
	unlink(path);

	listen_fd = socket(AF_UNIX, SOCK_STREAM, 0);
	if (listen_fd < 0)
		die("socket listen");

	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);
	if (bind(listen_fd, (struct sockaddr *)&addr, sizeof(addr)) < 0)
		die("bind");
	if (listen(listen_fd, 1) < 0)
		die("listen");

	pid = fork();
	if (pid < 0)
		die("fork");
	if (pid == 0) {
		client_fd = socket(AF_UNIX, SOCK_STREAM, 0);
		if (client_fd < 0)
			die("socket client");
		if (connect(client_fd, (struct sockaddr *)&addr, sizeof(addr)) < 0)
			die("connect");
		if (write(client_fd, phase, strlen(phase)) < 0)
			die("write client");
		close(client_fd);
		_exit(0);
	}

	server_fd = accept(listen_fd, NULL, NULL);
	if (server_fd < 0)
		die("accept");
	n = read(server_fd, buf, sizeof(buf));
	if (n < 0)
		die("read server");
	close(server_fd);
	close(listen_fd);
	unlink(path);
	if (waitpid(pid, NULL, 0) < 0)
		die("waitpid");
	return (fnv1a64(buf, (size_t)n));
}

int
main(int argc, char **argv)
{
	const char *phase;
	uint64_t getrandom_hash, urandom_hash, mixed_hash, socket_hash;

	phase = argc > 1 ? argv[1] : "default";
	getrandom_hash = sample_getrandom();
	urandom_hash = sample_urandom();
	mixed_hash = sample_mixed(getrandom_hash, urandom_hash);
	socket_hash = sample_unix_socket_roundtrip(phase);

	printf(
	    "phase=%s pid=%ld getrandom_fnv=0x%016llx urandom_fnv=0x%016llx mixed_fnv=0x%016llx socket_fnv=0x%016llx\n",
	    phase,
	    (long)getpid(),
	    (unsigned long long)getrandom_hash,
	    (unsigned long long)urandom_hash,
	    (unsigned long long)mixed_hash,
	    (unsigned long long)socket_hash);
	return (0);
}
