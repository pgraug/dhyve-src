#define _GNU_SOURCE

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/types.h>
#include <unistd.h>

#define MAX_ACTIONS 16
#define MAX_ACTION_LEN 64
#define MAX_LINE 256

struct config {
	const char *role;
	const char *ready_path;
	const char *log_path;
	const char *transcript_path;
	const char *phase;
	const char *host;
	int port;
	int requests;
	int action_count;
	char actions[MAX_ACTIONS][MAX_ACTION_LEN];
};

static void
die(const char *msg)
{
	perror(msg);
	exit(1);
}

static void
usage(void)
{
	fprintf(stderr,
	    "usage:\n"
	    "  netem_probe server --ready PATH --log PATH --transcript PATH "
	    "--port PORT --requests N\n"
	    "  netem_probe client --phase NAME --log PATH --transcript PATH "
	    "--host IP --port PORT --actions item,item\n");
	exit(2);
}

static FILE *
open_file(const char *path, const char *mode)
{
	FILE *fp;

	fp = fopen(path, mode);
	if (fp == NULL)
		die(path);
	return (fp);
}

static void
touch_ready(const char *path)
{
	FILE *fp;

	fp = open_file(path, "w");
	if (fputs("ready\n", fp) == EOF)
		die("write ready");
	if (fclose(fp) != 0)
		die("close ready");
}

static ssize_t
read_line(int fd, char *buf, size_t size)
{
	ssize_t n;
	size_t off;
	char ch;

	off = 0;
	while (off + 1 < size) {
		n = read(fd, &ch, 1);
		if (n < 0)
			die("read line");
		if (n == 0)
			break;
		buf[off++] = ch;
		if (ch == '\n')
			break;
	}
	buf[off] = '\0';
	return ((ssize_t)off);
}

static void
write_all(int fd, const char *buf)
{
	size_t len, off;
	ssize_t n;

	len = strlen(buf);
	off = 0;
	while (off < len) {
		n = write(fd, buf + off, len - off);
		if (n < 0)
			die("write");
		off += (size_t)n;
	}
}

static void
parse_actions(struct config *cfg, const char *arg)
{
	char *copy, *tok, *save;

	copy = strdup(arg);
	if (copy == NULL)
		die("strdup actions");

	for (tok = strtok_r(copy, ",", &save); tok != NULL;
	    tok = strtok_r(NULL, ",", &save)) {
		if (cfg->action_count >= MAX_ACTIONS) {
			fprintf(stderr, "too many actions\n");
			exit(1);
		}
		if (strlen(tok) >= MAX_ACTION_LEN) {
			fprintf(stderr, "action too long\n");
			exit(1);
		}
		snprintf(cfg->actions[cfg->action_count++], MAX_ACTION_LEN, "%s",
		    tok);
	}

	free(copy);
}

static void
parse_args(int argc, char **argv, struct config *cfg)
{
	int i;

	if (argc < 2)
		usage();

	memset(cfg, 0, sizeof(*cfg));
	cfg->role = argv[1];

	for (i = 2; i < argc; i++) {
		if (strcmp(argv[i], "--ready") == 0 && i + 1 < argc)
			cfg->ready_path = argv[++i];
		else if (strcmp(argv[i], "--log") == 0 && i + 1 < argc)
			cfg->log_path = argv[++i];
		else if (strcmp(argv[i], "--transcript") == 0 && i + 1 < argc)
			cfg->transcript_path = argv[++i];
		else if (strcmp(argv[i], "--phase") == 0 && i + 1 < argc)
			cfg->phase = argv[++i];
		else if (strcmp(argv[i], "--host") == 0 && i + 1 < argc)
			cfg->host = argv[++i];
		else if (strcmp(argv[i], "--port") == 0 && i + 1 < argc)
			cfg->port = atoi(argv[++i]);
		else if (strcmp(argv[i], "--requests") == 0 && i + 1 < argc)
			cfg->requests = atoi(argv[++i]);
		else if (strcmp(argv[i], "--actions") == 0 && i + 1 < argc)
			parse_actions(cfg, argv[++i]);
		else
			usage();
	}

	if (strcmp(cfg->role, "server") == 0) {
		if (cfg->ready_path == NULL || cfg->log_path == NULL ||
		    cfg->transcript_path == NULL || cfg->port <= 0 ||
		    cfg->requests <= 0)
			usage();
		return;
	}

	if (strcmp(cfg->role, "client") == 0) {
		if (cfg->phase == NULL || cfg->log_path == NULL ||
		    cfg->transcript_path == NULL || cfg->host == NULL ||
		    cfg->port <= 0 || cfg->action_count <= 0)
			usage();
		return;
	}

	usage();
}

static int
connect_tcp(const char *host, int port)
{
	struct sockaddr_in addr;
	int fd;

	fd = socket(AF_INET, SOCK_STREAM, 0);
	if (fd < 0)
		die("socket tcp client");

	memset(&addr, 0, sizeof(addr));
	addr.sin_family = AF_INET;
	addr.sin_port = htons((uint16_t)port);
	if (inet_pton(AF_INET, host, &addr.sin_addr) != 1) {
		fprintf(stderr, "invalid host %s\n", host);
		exit(1);
	}

	if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0)
		return (-1);

	return (fd);
}

static int
connect_tcp_timeout(const char *host, int port, int timeout_ms)
{
	struct pollfd pfd;
	struct sockaddr_in addr;
	socklen_t len;
	int fd, flags, so_error;

	fd = socket(AF_INET, SOCK_STREAM, 0);
	if (fd < 0)
		die("socket tcp client");

	memset(&addr, 0, sizeof(addr));
	addr.sin_family = AF_INET;
	addr.sin_port = htons((uint16_t)port);
	if (inet_pton(AF_INET, host, &addr.sin_addr) != 1) {
		fprintf(stderr, "invalid host %s\n", host);
		exit(1);
	}

	flags = fcntl(fd, F_GETFL, 0);
	if (flags < 0)
		die("fcntl getfl");
	if (fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0)
		die("fcntl setfl");

	if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) {
		if (errno != EINPROGRESS) {
			so_error = errno;
			close(fd);
			errno = so_error;
			return (-1);
		}

		pfd.fd = fd;
		pfd.events = POLLOUT;
		if (poll(&pfd, 1, timeout_ms) <= 0) {
			so_error = errno;
			close(fd);
			errno = so_error == 0 ? ETIMEDOUT : so_error;
			return (-1);
		}

		len = sizeof(so_error);
		if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &so_error, &len) < 0) {
			so_error = errno;
			close(fd);
			errno = so_error;
			return (-1);
		}
		if (so_error != 0) {
			close(fd);
			errno = so_error;
			return (-1);
		}
	}

	if (fcntl(fd, F_SETFL, flags) < 0)
		die("fcntl restorefl");

	return (fd);
}

static int
bind_and_listen_tcp(int port)
{
	struct sockaddr_in addr;
	int fd, on;

	fd = socket(AF_INET, SOCK_STREAM, 0);
	if (fd < 0)
		die("socket tcp server");

	on = 1;
	if (setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &on, sizeof(on)) < 0)
		die("setsockopt tcp");

	memset(&addr, 0, sizeof(addr));
	addr.sin_family = AF_INET;
	addr.sin_port = htons((uint16_t)port);
	addr.sin_addr.s_addr = htonl(INADDR_ANY);

	if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0)
		die("bind tcp");
	if (listen(fd, 8) < 0)
		die("listen tcp");

	return (fd);
}

static void
run_server(const struct config *cfg)
{
	char recv_buf[MAX_LINE], send_buf[MAX_LINE];
	FILE *log, *transcript;
	int listen_fd, conn_fd;
	int count;

	log = open_file(cfg->log_path, "w");
	transcript = open_file(cfg->transcript_path, "w");
	listen_fd = bind_and_listen_tcp(cfg->port);
	fprintf(log, "server listening port=%d\n", cfg->port);
	fflush(log);
	touch_ready(cfg->ready_path);

	for (count = 1; count <= cfg->requests; count++) {
		conn_fd = accept(listen_fd, NULL, NULL);
		if (conn_fd < 0)
			die("accept tcp");
		if (read_line(conn_fd, recv_buf, sizeof(recv_buf)) <= 0) {
			fprintf(stderr, "server short read\n");
			exit(1);
		}
		fprintf(transcript, "recv:%s", recv_buf);
		snprintf(send_buf, sizeof(send_buf), "ack:%d:%s", count, recv_buf);
		write_all(conn_fd, send_buf);
		fprintf(transcript, "send:%s", send_buf);
		fflush(transcript);
		close(conn_fd);
	}

	close(listen_fd);
	fclose(transcript);
	fclose(log);
}

static void
run_client(const struct config *cfg)
{
	char recv_buf[MAX_LINE], send_buf[MAX_LINE];
	const char *action, *payload;
	FILE *log, *transcript;
	int fd;
	int i;

	log = open_file(cfg->log_path, "w");
	transcript = open_file(cfg->transcript_path, "w");

	for (i = 0; i < cfg->action_count; i++) {
		action = cfg->actions[i];
		payload = strchr(action, ':');
		if (payload == NULL) {
			fprintf(stderr, "invalid action\n");
			exit(1);
		}
		payload++;

		if (strncmp(action, "drop:", 5) == 0)
			fd = connect_tcp_timeout(cfg->host, cfg->port, 200);
		else
			fd = connect_tcp(cfg->host, cfg->port);
		if (fd < 0) {
			if (strncmp(action, "drop:", 5) == 0) {
				fprintf(transcript, "drop:%s:connect-failed\n", payload);
				fflush(transcript);
				continue;
			}
			die("connect tcp");
		}

		if (strncmp(action, "ping:", 5) == 0) {
			snprintf(send_buf, sizeof(send_buf), "%s|%s\n", cfg->phase,
			    payload);
			write_all(fd, send_buf);
			fprintf(transcript, "send:%s", send_buf);
			if (read_line(fd, recv_buf, sizeof(recv_buf)) <= 0) {
				fprintf(stderr, "client ack failed\n");
				exit(1);
			}
			fprintf(transcript, "recv:%s", recv_buf);
			fflush(transcript);
		} else if (strncmp(action, "drop:", 5) == 0) {
			struct timeval tv;

			tv.tv_sec = 0;
			tv.tv_usec = 200000;
			if (setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv)) < 0)
				die("setsockopt rcvtimeo");
			snprintf(send_buf, sizeof(send_buf), "%s|%s\n", cfg->phase,
			    payload);
			write_all(fd, send_buf);
			fprintf(transcript, "send:%s", send_buf);
			if (read_line(fd, recv_buf, sizeof(recv_buf)) <= 0) {
				fprintf(transcript, "drop:%s:timeout\n", payload);
			} else {
				fprintf(transcript, "unexpected-ack:%s", recv_buf);
			}
			fflush(transcript);
		} else {
			fprintf(stderr, "unknown action\n");
			exit(1);
		}

		close(fd);
	}

	fclose(transcript);
	fclose(log);
}

int
main(int argc, char **argv)
{
	struct config cfg;

	parse_args(argc, argv, &cfg);

	if (strcmp(cfg.role, "server") == 0) {
		run_server(&cfg);
		return (0);
	}

	run_client(&cfg);
	return (0);
}
