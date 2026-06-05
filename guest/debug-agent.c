/*
 * debug-agent - simple command agent for dhv debug sessions.
 *
 * The agent speaks a line-based protocol on stdin/stdout:
 *   READY
 *   RUN <len>\n<command-bytes>
 *   RESULT <exit_code> <output_len>\n<output-bytes>
 *   STOP
 *
 * Commands execute via /bin/sh -lc with cwd set to /test.
 */

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <termios.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static void
set_raw_mode(int fd)
{
	struct termios tio;

	if (!isatty(fd))
		return;
	if (tcgetattr(fd, &tio) != 0)
		return;

	tio.c_iflag &= ~(BRKINT | ICRNL | INPCK | ISTRIP | IXON);
	tio.c_oflag &= ~(OPOST);
	tio.c_cflag |= CS8;
	tio.c_lflag &= ~(ECHO | ICANON | IEXTEN | ISIG);
	tio.c_cc[VMIN] = 1;
	tio.c_cc[VTIME] = 0;
	(void)tcsetattr(fd, TCSAFLUSH, &tio);
}

static int
read_exact(int fd, void *buf, size_t len)
{
	char *p;
	ssize_t n;

	p = buf;
	while (len > 0) {
		n = read(fd, p, len);
		if (n == 0)
			return (-1);
		if (n < 0) {
			if (errno == EINTR)
				continue;
			return (-1);
		}
		p += n;
		len -= (size_t)n;
	}
	return (0);
}

static int
write_exact(int fd, const void *buf, size_t len)
{
	const char *p;
	ssize_t n;

	p = buf;
	while (len > 0) {
		n = write(fd, p, len);
		if (n < 0) {
			if (errno == EINTR)
				continue;
			return (-1);
		}
		p += n;
		len -= (size_t)n;
	}
	return (0);
}

static int
read_line(int fd, char *buf, size_t cap)
{
	size_t len;
	ssize_t n;
	char ch;

	len = 0;
	while (len + 1 < cap) {
		n = read(fd, &ch, 1);
		if (n == 0)
			return (-1);
		if (n < 0) {
			if (errno == EINTR)
				continue;
			return (-1);
		}
		buf[len++] = ch;
		if (ch == '\n')
			break;
	}
	buf[len] = '\0';
	return (0);
}

static int
run_command(const char *command, char **output, size_t *output_len)
{
	char *buf;
	char tmp[4096];
	int pipefd[2];
	int status;
	pid_t pid;
	size_t cap, len;
	ssize_t n;

	status = 0;

	if (pipe(pipefd) != 0)
		return (127);

	pid = fork();
	if (pid < 0) {
		close(pipefd[0]);
		close(pipefd[1]);
		return (127);
	}

	if (pid == 0) {
		dup2(pipefd[1], STDOUT_FILENO);
		dup2(pipefd[1], STDERR_FILENO);
		close(pipefd[0]);
		close(pipefd[1]);
		if (chdir("/test") != 0)
			(void)chdir("/");
		execl("/bin/sh", "sh", "-lc", command, (char *)NULL);
		perror("execl");
		_exit(127);
	}

	close(pipefd[1]);
	buf = NULL;
	cap = 0;
	len = 0;
	for (;;) {
		n = read(pipefd[0], tmp, sizeof(tmp));
		if (n == 0)
			break;
		if (n < 0) {
			if (errno == EINTR)
				continue;
			break;
		}
		if (len + (size_t)n + 1 > cap) {
			size_t new_cap;
			char *new_buf;

			new_cap = cap == 0 ? 8192 : cap;
			while (len + (size_t)n + 1 > new_cap)
				new_cap *= 2;
			new_buf = realloc(buf, new_cap);
			if (new_buf == NULL) {
				free(buf);
				close(pipefd[0]);
				waitpid(pid, &status, 0);
				return (127);
			}
			buf = new_buf;
			cap = new_cap;
		}
		memcpy(buf + len, tmp, (size_t)n);
		len += (size_t)n;
	}
	close(pipefd[0]);
	waitpid(pid, &status, 0);

	if (buf == NULL) {
		buf = calloc(1, 1);
		if (buf == NULL)
			return (127);
	}
	buf[len] = '\0';
	*output = buf;
	*output_len = len;

	if (WIFEXITED(status))
		return (WEXITSTATUS(status));
	if (WIFSIGNALED(status))
		return (128 + WTERMSIG(status));
	return (127);
}

int
main(void)
{
	char *command;
	char *output;
	char header[128];
	long len;
	size_t output_len;
	int exit_code;

	set_raw_mode(STDIN_FILENO);
	setvbuf(stdout, NULL, _IONBF, 0);

	if (write_exact(STDOUT_FILENO, "READY\n", 6) != 0)
		return (1);

	for (;;) {
		if (read_line(STDIN_FILENO, header, sizeof(header)) != 0)
			return (0);
		if (strcmp(header, "STOP\n") == 0)
			return (0);
		if (sscanf(header, "RUN %ld\n", &len) != 1 || len < 0)
			return (1);

		command = calloc((size_t)len + 1, 1);
		if (command == NULL)
			return (1);
		if (read_exact(STDIN_FILENO, command, (size_t)len) != 0) {
			free(command);
			return (1);
		}
		command[len] = '\0';

		exit_code = run_command(command, &output, &output_len);
		free(command);

		if (printf("RESULT %d %zu\n", exit_code, output_len) < 0) {
			free(output);
			return (1);
		}
		if (output_len > 0 && write_exact(STDOUT_FILENO, output, output_len) != 0) {
			free(output);
			return (1);
		}
		free(output);
	}
}
