#include <arpa/inet.h>
#include <errno.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <unistd.h>

#define REQUEST_COUNT 3
#define CONNECT_RETRIES 60
#define CONNECT_DELAY_SECS 1

static void
die_errno(const char *what)
{

	fprintf(stderr, "%s: %s\n", what, strerror(errno));
	exit(1);
}

static void
die_message(const char *what)
{

	fprintf(stderr, "%s\n", what);
	exit(1);
}

static int
parse_port(const char *value)
{
	char *end;
	long port;

	errno = 0;
	port = strtol(value, &end, 10);
	if (errno != 0 || *end != '\0' || port < 1 || port > 65535)
		die_message("invalid port");

	return ((int)port);
}

static int
read_line(int fd, char *buf, size_t size)
{
	size_t off;
	ssize_t nread;

	if (size == 0)
		die_message("read buffer too small");

	off = 0;
	for (;;) {
		if (off == size - 1)
			die_message("line too long");

		nread = read(fd, &buf[off], 1);
		if (nread < 0)
			die_errno("read");
		if (nread == 0)
			die_message("unexpected EOF");

		if (buf[off] == '\n') {
			buf[off] = '\0';
			return ((int)off);
		}
		off++;
	}
}

static void
write_all(int fd, const char *buf, size_t len)
{
	ssize_t nwritten;

	while (len > 0) {
		nwritten = write(fd, buf, len);
		if (nwritten < 0)
			die_errno("write");
		buf += nwritten;
		len -= (size_t)nwritten;
	}
}

static void
run_server(int port)
{
	struct sockaddr_in addr;
	char actual[128];
	char expected[128];
	char reply[128];
	int client_fd;
	int i;
	int one;
	int server_fd;

	server_fd = socket(AF_INET, SOCK_STREAM, 0);
	if (server_fd < 0)
		die_errno("socket");

	one = 1;
	if (setsockopt(server_fd, SOL_SOCKET, SO_REUSEADDR, &one,
	    sizeof(one)) != 0)
		die_errno("setsockopt");

	memset(&addr, 0, sizeof(addr));
	addr.sin_family = AF_INET;
	addr.sin_addr.s_addr = htonl(INADDR_ANY);
	addr.sin_port = htons((uint16_t)port);

	if (bind(server_fd, (struct sockaddr *)&addr, sizeof(addr)) != 0)
		die_errno("bind");
	if (listen(server_fd, 1) != 0)
		die_errno("listen");

	printf("server-ready port=%d\n", port);
	if (fflush(stdout) != 0)
		die_errno("fflush");

	client_fd = accept(server_fd, NULL, NULL);
	if (client_fd < 0)
		die_errno("accept");

	for (i = 1; i <= REQUEST_COUNT; i++) {
		snprintf(expected, sizeof(expected), "request-%d", i);
		(void)read_line(client_fd, actual, sizeof(actual));
		if (strcmp(actual, expected) != 0)
			die_message("server received unexpected request");

		printf("server-recv %s\n", actual);
		if (fflush(stdout) != 0)
			die_errno("fflush");

		snprintf(reply, sizeof(reply), "reply-%d\n", i);
		write_all(client_fd, reply, strlen(reply));
	}

	if (close(client_fd) != 0)
		die_errno("close client");
	if (close(server_fd) != 0)
		die_errno("close server");

	printf("server-done requests=%d\n", REQUEST_COUNT);
	if (fflush(stdout) != 0)
		die_errno("fflush");
}

static int
connect_once(const char *host, int port)
{
	struct addrinfo hints;
	struct addrinfo *ai;
	struct addrinfo *it;
	char port_text[16];
	int error;
	int fd;

	memset(&hints, 0, sizeof(hints));
	hints.ai_family = AF_INET;
	hints.ai_socktype = SOCK_STREAM;

	snprintf(port_text, sizeof(port_text), "%d", port);
	error = getaddrinfo(host, port_text, &hints, &ai);
	if (error != 0)
		return (-1);

	fd = -1;
	for (it = ai; it != NULL; it = it->ai_next) {
		fd = socket(it->ai_family, it->ai_socktype, it->ai_protocol);
		if (fd < 0)
			continue;
		if (connect(fd, it->ai_addr, it->ai_addrlen) == 0)
			break;
		close(fd);
		fd = -1;
	}

	freeaddrinfo(ai);
	return (fd);
}

static void
run_client(const char *host, int port)
{
	char actual[128];
	char expected[128];
	char request[128];
	int fd;
	int i;
	int retry;

	fd = -1;
	for (retry = 0; retry < CONNECT_RETRIES; retry++) {
		fd = connect_once(host, port);
		if (fd >= 0)
			break;
		sleep(CONNECT_DELAY_SECS);
	}
	if (fd < 0)
		die_message("client failed to connect");

	printf("client-connected host=%s port=%d retries=%d\n", host, port,
	    retry);
	if (fflush(stdout) != 0)
		die_errno("fflush");

	for (i = 1; i <= REQUEST_COUNT; i++) {
		snprintf(request, sizeof(request), "request-%d\n", i);
		write_all(fd, request, strlen(request));
		printf("client-sent request-%d\n", i);
		if (fflush(stdout) != 0)
			die_errno("fflush");

		snprintf(expected, sizeof(expected), "reply-%d", i);
		(void)read_line(fd, actual, sizeof(actual));
		if (strcmp(actual, expected) != 0)
			die_message("client received unexpected reply");

		printf("client-recv %s\n", actual);
		if (fflush(stdout) != 0)
			die_errno("fflush");
	}

	if (close(fd) != 0)
		die_errno("close");

	printf("client-done requests=%d\n", REQUEST_COUNT);
	if (fflush(stdout) != 0)
		die_errno("fflush");
}

int
main(int argc, char **argv)
{
	if (argc < 3)
		die_message("usage: payload server <port> | payload client <host> <port>");

	if (strcmp(argv[1], "server") == 0) {
		if (argc != 3)
			die_message("usage: payload server <port>");
		run_server(parse_port(argv[2]));
		return (0);
	}

	if (strcmp(argv[1], "client") == 0) {
		if (argc != 4)
			die_message("usage: payload client <host> <port>");
		run_client(argv[2], parse_port(argv[3]));
		return (0);
	}

	die_message("unknown mode");
}
