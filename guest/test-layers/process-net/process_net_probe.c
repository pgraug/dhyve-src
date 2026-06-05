#define _GNU_SOURCE

#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <stdbool.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/un.h>
#include <unistd.h>

#define MAX_ACTIONS 16
#define MAX_ACTION_LEN 64
#define MAX_LINE 256

struct config {
	const char *role;
	const char *ready_path;
	const char *log_path;
	const char *transcript_path;
	const char *control_sock;
	const char *worker_name;
	int port;
	int requests;
	int generation;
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
	    "  process_net_probe tcp-server --ready PATH --log PATH "
	    "--transcript PATH --port PORT --requests N\n"
	    "  process_net_probe control-server --ready PATH --log PATH "
	    "--transcript PATH --control-sock PATH\n"
	    "  process_net_probe worker --ready PATH --log PATH --transcript PATH "
	    "--tcp-port PORT --control-sock PATH --worker NAME --generation N "
	    "--actions item,item\n");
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

static int
connect_tcp(int port)
{
	struct sockaddr_in addr;
	int fd;

	fd = socket(AF_INET, SOCK_STREAM, 0);
	if (fd < 0)
		die("socket tcp client");

	memset(&addr, 0, sizeof(addr));
	addr.sin_family = AF_INET;
	addr.sin_port = htons((uint16_t)port);
	addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);

	if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0)
		die("connect tcp");

	return (fd);
}

static int
connect_unix(const char *path)
{
	struct sockaddr_un addr;
	int fd;

	fd = socket(AF_UNIX, SOCK_STREAM, 0);
	if (fd < 0)
		die("socket unix client");

	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);

	if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0)
		die("connect unix");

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
	addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);

	if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0)
		die("bind tcp");
	if (listen(fd, 8) < 0)
		die("listen tcp");

	return (fd);
}

static int
bind_and_listen_unix(const char *path)
{
	struct sockaddr_un addr;
	int fd;

	fd = socket(AF_UNIX, SOCK_STREAM, 0);
	if (fd < 0)
		die("socket unix server");

	unlink(path);
	memset(&addr, 0, sizeof(addr));
	addr.sun_family = AF_UNIX;
	strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);

	if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0)
		die("bind unix");
	if (listen(fd, 8) < 0)
		die("listen unix");

	return (fd);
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
		else if ((strcmp(argv[i], "--port") == 0 ||
		    strcmp(argv[i], "--tcp-port") == 0) && i + 1 < argc)
			cfg->port = atoi(argv[++i]);
		else if (strcmp(argv[i], "--requests") == 0 && i + 1 < argc)
			cfg->requests = atoi(argv[++i]);
		else if (strcmp(argv[i], "--control-sock") == 0 && i + 1 < argc)
			cfg->control_sock = argv[++i];
		else if (strcmp(argv[i], "--worker") == 0 && i + 1 < argc)
			cfg->worker_name = argv[++i];
		else if (strcmp(argv[i], "--generation") == 0 && i + 1 < argc)
			cfg->generation = atoi(argv[++i]);
		else if (strcmp(argv[i], "--actions") == 0 && i + 1 < argc)
			parse_actions(cfg, argv[++i]);
		else
			usage();
	}

	if (cfg->ready_path == NULL || cfg->log_path == NULL ||
	    cfg->transcript_path == NULL)
		usage();

	if (strcmp(cfg->role, "tcp-server") == 0) {
		if (cfg->port <= 0 || cfg->requests <= 0)
			usage();
		return;
	}

	if (strcmp(cfg->role, "control-server") == 0) {
		if (cfg->control_sock == NULL)
			usage();
		return;
	}

	if (strcmp(cfg->role, "worker") == 0) {
		if (cfg->port <= 0 || cfg->control_sock == NULL ||
		    cfg->worker_name == NULL || cfg->generation <= 0 ||
		    cfg->action_count <= 0)
			usage();
		return;
	}

	usage();
}

static void
log_line(FILE *log, const char *fmt, ...)
{
	va_list ap;

	va_start(ap, fmt);
	vfprintf(log, fmt, ap);
	va_end(ap);
	fflush(log);
}

static void
transcript_line(FILE *fp, const char *fmt, ...)
{
	va_list ap;

	va_start(ap, fmt);
	vfprintf(fp, fmt, ap);
	va_end(ap);
	fflush(fp);
}

static void
run_tcp_server(const struct config *cfg)
{
	char recv_buf[MAX_LINE], send_buf[MAX_LINE];
	FILE *log, *transcript;
	int listen_fd, conn_fd;
	int count;

	log = open_file(cfg->log_path, "w");
	transcript = open_file(cfg->transcript_path, "w");
	listen_fd = bind_and_listen_tcp(cfg->port);
	log_line(log, "tcp-server listening port=%d\n", cfg->port);
	touch_ready(cfg->ready_path);

	for (count = 1; count <= cfg->requests; count++) {
		conn_fd = accept(listen_fd, NULL, NULL);
		if (conn_fd < 0)
			die("accept tcp");
		if (read_line(conn_fd, recv_buf, sizeof(recv_buf)) <= 0) {
			fprintf(stderr, "tcp server short read\n");
			exit(1);
		}
		transcript_line(transcript, "recv:%s", recv_buf);
		snprintf(send_buf, sizeof(send_buf), "ack:%d:%s", count, recv_buf);
		write_all(conn_fd, send_buf);
		transcript_line(transcript, "send:%s", send_buf);
		close(conn_fd);
	}

	close(listen_fd);
	fclose(transcript);
	fclose(log);
}

static void
run_worker(const struct config *cfg)
{
	char recv_buf[MAX_LINE], send_buf[MAX_LINE], control_reply[MAX_LINE];
	FILE *log, *transcript;
	const char *action, *payload;
	int control_fd, tcp_fd;
	int i;

	log = open_file(cfg->log_path, "w");
	transcript = open_file(cfg->transcript_path,
	    cfg->generation == 1 ? "w" : "a");

	control_fd = connect_unix(cfg->control_sock);
	snprintf(send_buf, sizeof(send_buf), "hello %s %d\n", cfg->worker_name,
	    cfg->generation);
	write_all(control_fd, send_buf);
	if (read_line(control_fd, control_reply, sizeof(control_reply)) <= 0) {
		fprintf(stderr, "worker control hello failed\n");
		exit(1);
	}
	transcript_line(transcript, "control:%s", control_reply);
	touch_ready(cfg->ready_path);

	for (i = 0; i < cfg->action_count; i++) {
		action = cfg->actions[i];
		payload = strchr(action, ':');
		if (payload == NULL) {
			fprintf(stderr, "invalid action\n");
			exit(1);
		}
		payload++;

		if (strncmp(action, "tcp:", 4) == 0) {
			tcp_fd = connect_tcp(cfg->port);
			snprintf(send_buf, sizeof(send_buf), "%s|g%d|%s\n",
			    cfg->worker_name, cfg->generation, payload);
			write_all(tcp_fd, send_buf);
			transcript_line(transcript, "tcp-send:%s", send_buf);
			if (read_line(tcp_fd, recv_buf, sizeof(recv_buf)) <= 0) {
				fprintf(stderr, "worker tcp ack failed\n");
				exit(1);
			}
			transcript_line(transcript, "tcp-recv:%s", recv_buf);
			close(tcp_fd);
		} else if (strncmp(action, "control:", 8) == 0) {
			snprintf(send_buf, sizeof(send_buf), "event %s %d %s\n",
			    cfg->worker_name, cfg->generation, payload);
			write_all(control_fd, send_buf);
			if (read_line(control_fd, recv_buf, sizeof(recv_buf)) <= 0) {
				fprintf(stderr, "worker control reply failed\n");
				exit(1);
			}
			transcript_line(transcript, "control:%s", recv_buf);
		} else {
			fprintf(stderr, "unknown action\n");
			exit(1);
		}
	}

	close(control_fd);
	fclose(transcript);
	fclose(log);
}

static void
run_control_server(const struct config *cfg)
{
	char recv_buf[MAX_LINE], reply[MAX_LINE];
	FILE *log, *transcript;
	int listen_fd, conn_fd;
	int remaining;

	log = open_file(cfg->log_path, "w");
	transcript = open_file(cfg->transcript_path, "w");
	listen_fd = bind_and_listen_unix(cfg->control_sock);
	chmod(cfg->control_sock, 0777);
	log_line(log, "control-server listening sock=%s\n", cfg->control_sock);
	touch_ready(cfg->ready_path);

	remaining = 3;
	while (remaining > 0) {
		conn_fd = accept(listen_fd, NULL, NULL);
		if (conn_fd < 0)
			die("accept unix");

		while (read_line(conn_fd, recv_buf, sizeof(recv_buf)) > 0) {
			transcript_line(transcript, "recv:%s", recv_buf);
			if (strncmp(recv_buf, "hello ", 6) == 0) {
				snprintf(reply, sizeof(reply), "hello-ack\n");
			} else if (strncmp(recv_buf, "event ", 6) == 0) {
				remaining--;
				snprintf(reply, sizeof(reply), "event-ack:%d\n", remaining);
			} else {
				fprintf(stderr, "unknown control message\n");
				exit(1);
			}
			write_all(conn_fd, reply);
			transcript_line(transcript, "send:%s", reply);
		}

		close(conn_fd);
	}

	close(listen_fd);
	unlink(cfg->control_sock);
	fclose(transcript);
	fclose(log);
}

int
main(int argc, char **argv)
{
	struct config cfg;

	parse_args(argc, argv, &cfg);

	if (strcmp(cfg.role, "tcp-server") == 0) {
		run_tcp_server(&cfg);
		return (0);
	}

	if (strcmp(cfg.role, "worker") == 0) {
		run_worker(&cfg);
		return (0);
	}

	if (strcmp(cfg.role, "control-server") == 0) {
		run_control_server(&cfg);
		return (0);
	}

	usage();
}
