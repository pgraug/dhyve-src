/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

#include <sys/types.h>
#include <sys/socket.h>
#include <sys/un.h>

#include <pthread.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#include <machine/vmm.h>
#include <x86/segments.h>

#include <vmmapi.h>

#include "bhyverun.h"
#include "config.h"
#include "director_runtime.h"
#include "dhyve_log.h"
#include "sockstream.h"

#define	DIRECTOR_RUNTIME_MAGIC	0x44525631U
#define	DIRECTOR_RUNTIME_VERSION	1U

enum director_wire_type {
	DIRECTOR_WIRE_READY = 1,
	DIRECTOR_WIRE_STOPPED = 2,
	DIRECTOR_WIRE_RESUME = 3,
	DIRECTOR_WIRE_SHUTDOWN = 4,
	DIRECTOR_WIRE_PAUSE = 5,
};

enum director_command_kind {
	DIRECTOR_COMMAND_NONE = 0,
	DIRECTOR_COMMAND_RESUME,
	DIRECTOR_COMMAND_PAUSE,
	DIRECTOR_COMMAND_SHUTDOWN,
};

struct director_wire_msg {
	uint32_t magic;
	uint16_t version;
	uint16_t type;
	uint64_t stop_seq;
	uint64_t branch_count;
	uint64_t vtime_ns;
	uint64_t probe_id;
	uint64_t arg0;
	uint64_t arg1;
	uint64_t arg2;
	uint32_t vcpu_id;
	uint32_t reserved;
};

struct director_stop_state {
	bool pending;
	bool host_pause;
	enum director_stop_kind kind;
	uint64_t stop_seq;
	uint64_t branch_count;
	uint64_t vtime_ns;
	uint64_t probe_id;
	uint64_t arg0;
	uint64_t arg1;
	uint64_t arg2;
	uint32_t vcpu_id;
};

struct director_runtime_state {
	bool enabled;
	int fd;
	uint64_t next_stop_seq;
	uint64_t target_probe_id;
	struct director_stop_state stop;
	bool thread_started;
	bool reader_failed;
	bool pause_pending;
	bool shutdown_pending;
	bool stop_sent;
	pthread_t reader_thread;
	pthread_mutex_t lock;
	pthread_cond_t cond;
	struct director_wire_msg command;
	enum director_command_kind command_kind;
	char *heuristic_ready_pattern;
	char *log_stop_pattern;
	bool log_pattern_matched;
	enum director_stop_kind log_pattern_kind;
};

static struct director_runtime_state director_runtime = {
	.enabled = false,
	.fd = -1,
	.next_stop_seq = 1,
	.lock = PTHREAD_MUTEX_INITIALIZER,
	.cond = PTHREAD_COND_INITIALIZER,
	.heuristic_ready_pattern = NULL,
	.log_stop_pattern = NULL,
	.log_pattern_matched = false,
};

static void	*director_runtime_reader_thread(void *arg);
static int	director_runtime_connect(const char *path);
static int	director_runtime_send_event(void);
static int	director_runtime_restore_stop(void);
static int	director_runtime_wait_for_command(struct director_wire_msg *msg,
	    enum director_command_kind *kind);
static bool	director_runtime_should_interrupt(struct director_wire_msg *msg,
	    enum director_command_kind kind);

bool
director_runtime_enabled(void)
{

	return (director_runtime.enabled);
}

bool
director_runtime_stop_pending(void)
{

	return (director_runtime.enabled && director_runtime.stop.pending);
}

bool
director_runtime_should_stop_probe(uint64_t probe_id)
{

	return (director_runtime.target_probe_id == 0 ||
	    director_runtime.target_probe_id == probe_id);
}

int
director_runtime_init(void)
{
	const char *path;
	int error;

	if (!get_config_bool_default("dhyve.director.enabled", false))
		return (0);

	path = get_config_value("dhyve.director.control");
	if (path == NULL || path[0] == '\0') {
		fprintf(stderr,
		    "director runtime enabled but dhyve.director.control is unset\n");
		return (-1);
	}

	error = director_runtime_connect(path);
	if (error != 0)
		return (error);
	error = pthread_create(&director_runtime.reader_thread, NULL,
	    director_runtime_reader_thread, NULL);
	if (error != 0) {
		fprintf(stderr, "pthread_create(director_runtime_reader): %s\n",
		    strerror(error));
		close(director_runtime.fd);
		director_runtime.fd = -1;
		return (-1);
	}
	director_runtime.thread_started = true;

	director_runtime.enabled = true;
	error = director_runtime_restore_stop();
	if (error != 0)
		return (error);

	const char *pattern;
	pattern = get_config_value("dhyve.director.heuristic_ready_pattern");
	if (pattern != NULL && pattern[0] != '\0')
		director_runtime.heuristic_ready_pattern = strdup(pattern);
	pattern = get_config_value("dhyve.director.log_stop_pattern");
	if (pattern != NULL && pattern[0] != '\0')
		director_runtime.log_stop_pattern = strdup(pattern);

	dhyve_log_det(DHYVE_LOG_VMEXIT,
	    "director runtime connected control=%s", path);
	return (0);
}

void
director_runtime_cleanup(void)
{

	if (director_runtime.fd >= 0) {
		close(director_runtime.fd);
		director_runtime.fd = -1;
	}
	if (director_runtime.thread_started) {
		(void)pthread_join(director_runtime.reader_thread, NULL);
		director_runtime.thread_started = false;
	}
	pthread_mutex_lock(&director_runtime.lock);
	director_runtime.reader_failed = false;
	director_runtime.pause_pending = false;
	director_runtime.shutdown_pending = false;
	director_runtime.stop_sent = false;
	director_runtime.command_kind = DIRECTOR_COMMAND_NONE;
	pthread_mutex_unlock(&director_runtime.lock);
	director_runtime.enabled = false;
	director_runtime.stop.pending = false;
	director_runtime.target_probe_id = 0;
	if (director_runtime.heuristic_ready_pattern != NULL) {
		free(director_runtime.heuristic_ready_pattern);
		director_runtime.heuristic_ready_pattern = NULL;
	}
	if (director_runtime.log_stop_pattern != NULL) {
		free(director_runtime.log_stop_pattern);
		director_runtime.log_stop_pattern = NULL;
	}
	director_runtime.log_pattern_matched = false;
}

int
director_runtime_record_stop(enum director_stop_kind kind, int vcpuid,
	    const struct vm_exit *vme, uint64_t probe_id, uint64_t arg0,
	    uint64_t arg1, uint64_t arg2)
{
	struct director_stop_state *stop;

	if (!director_runtime.enabled)
		return (-1);

	stop = &director_runtime.stop;
	stop->pending = true;
	stop->host_pause = false;
	stop->kind = kind;
	stop->stop_seq = director_runtime.next_stop_seq++;
	stop->branch_count = vme->branch_count_total;
	stop->vtime_ns = vme->vtime_ns_total;
	stop->probe_id = probe_id;
	stop->arg0 = arg0;
	stop->arg1 = arg1;
	stop->arg2 = arg2;
	stop->vcpu_id = vcpuid;

	return (0);
}

int
director_runtime_handle_stop(void)
{
	struct director_wire_msg msg;
	struct director_stop_state *stop;
	enum director_command_kind kind;
	int error;

	if (!director_runtime.enabled)
		return (VMEXIT_ABORT);

	stop = &director_runtime.stop;
	if (!stop->pending)
		return (VMEXIT_ABORT);

	pthread_mutex_lock(&director_runtime.lock);
	director_runtime.stop_sent = false;
	pthread_mutex_unlock(&director_runtime.lock);
	error = director_runtime_send_event();
	if (error != 0)
		return (VMEXIT_ABORT);

	for (;;) {
		error = director_runtime_wait_for_command(&msg, &kind);
		if (error != 0)
			return (VMEXIT_ABORT);

		switch (kind) {
		case DIRECTOR_COMMAND_RESUME:
			if (msg.stop_seq != stop->stop_seq) {
				dhyve_log_det(DHYVE_LOG_VMEXIT,
				    "director stale resume expected=%lu got=%lu",
				    (unsigned long)stop->stop_seq,
				    (unsigned long)msg.stop_seq);
				continue;
			}
			error = director_runtime_arm_fence(fbsdrun_vcpu(stop->vcpu_id),
			    msg.branch_count);
			if (error != 0)
				return (VMEXIT_ABORT);
			director_runtime.target_probe_id = msg.probe_id;
			stop->pending = false;
			if (stop->host_pause && fbsdrun_resumecpu(stop->vcpu_id) != 0) {
				fprintf(stderr, "director resume failed for vcpu %u\n",
				    stop->vcpu_id);
				return (VMEXIT_ABORT);
			}
			return (VMEXIT_CONTINUE);
		case DIRECTOR_COMMAND_PAUSE:
			continue;
		case DIRECTOR_COMMAND_SHUTDOWN:
			stop->pending = false;
			return (VMEXIT_HALT);
		default:
			dhyve_log_det(DHYVE_LOG_VMEXIT,
			    "director unknown command type=%u", msg.type);
			break;
		}
	}
}

static int
director_runtime_connect(const char *path)
{
	struct sockaddr_un addr;
	int fd;

	fd = socket(PF_UNIX, SOCK_STREAM, 0);
	if (fd < 0) {
		perror("socket(PF_UNIX)");
		return (-1);
	}

	bzero(&addr, sizeof(addr));
	addr.sun_family = AF_UNIX;
	if (strlcpy(addr.sun_path, path, sizeof(addr.sun_path)) >=
	    sizeof(addr.sun_path)) {
		fprintf(stderr, "director control path too long: %s\n", path);
		close(fd);
		return (-1);
	}

	if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
		perror("connect(dhyve.director.control)");
		close(fd);
		return (-1);
	}

	director_runtime.fd = fd;
	return (0);
}

bool
director_runtime_debug_pending(void)
{
	bool pending;

	pthread_mutex_lock(&director_runtime.lock);
	pending = director_runtime.pause_pending ||
	    director_runtime.shutdown_pending;
	pthread_mutex_unlock(&director_runtime.lock);
	return (pending);
}

int
director_runtime_handle_debug(int vcpuid, const struct vm_exit *vme)
{
	struct director_stop_state *stop;
	bool send_stop;

	if (!director_runtime.enabled)
		return (VMEXIT_ABORT);

	pthread_mutex_lock(&director_runtime.lock);
	if (director_runtime.shutdown_pending) {
		pthread_mutex_unlock(&director_runtime.lock);
		return (VMEXIT_HALT);
	}
	send_stop = director_runtime.pause_pending;
	director_runtime.pause_pending = false;
	pthread_mutex_unlock(&director_runtime.lock);
	if (!send_stop)
		return (VMEXIT_CONTINUE);

	stop = &director_runtime.stop;
	if (!stop->pending) {
		stop->pending = true;
		stop->host_pause = true;
		stop->kind = DIRECTOR_STOP_PROBE;
		stop->stop_seq = director_runtime.next_stop_seq++;
		stop->branch_count = vme->branch_count_total;
		stop->vtime_ns = vme->vtime_ns_total;
		stop->probe_id = 0;
		stop->arg0 = 0;
		stop->vcpu_id = vcpuid;
	}

	return (director_runtime_handle_stop());
}

static int
director_runtime_send_event(void)
{
	struct director_wire_msg msg;
	struct director_stop_state *stop;
	ssize_t nbytes;

	stop = &director_runtime.stop;
	bzero(&msg, sizeof(msg));
	msg.magic = DIRECTOR_RUNTIME_MAGIC;
	msg.version = DIRECTOR_RUNTIME_VERSION;
	msg.type = stop->kind == DIRECTOR_STOP_READY ?
	    DIRECTOR_WIRE_READY : DIRECTOR_WIRE_STOPPED;
	msg.stop_seq = stop->stop_seq;
	msg.branch_count = stop->branch_count;
	msg.vtime_ns = stop->vtime_ns;
	msg.probe_id = stop->probe_id;
	msg.arg0 = stop->arg0;
	msg.arg1 = stop->arg1;
	msg.arg2 = stop->arg2;
	msg.vcpu_id = stop->vcpu_id;

	nbytes = stream_write(director_runtime.fd, &msg, sizeof(msg));
	if (nbytes != sizeof(msg)) {
		fprintf(stderr, "director event write failed\n");
		return (-1);
	}
	pthread_mutex_lock(&director_runtime.lock);
	director_runtime.stop_sent = true;
	pthread_mutex_unlock(&director_runtime.lock);

	dhyve_log_det(DHYVE_LOG_VMEXIT,
	    "director stop kind=%u stop_seq=%lu branch_count=%lu probe_id=%lu",
	    msg.type, (unsigned long)msg.stop_seq,
	    (unsigned long)msg.branch_count, (unsigned long)msg.probe_id);
	return (0);
}

static void *
director_runtime_reader_thread(void *arg __unused)
{
	struct director_wire_msg msg;
	enum director_command_kind kind;
	ssize_t nbytes;

	for (;;) {
		nbytes = stream_read(director_runtime.fd, &msg, sizeof(msg));
		if (nbytes == 0)
			break;
		if (nbytes != sizeof(msg)) {
			fprintf(stderr, "director command read failed\n");
			break;
		}
		if (msg.magic != DIRECTOR_RUNTIME_MAGIC ||
		    msg.version != DIRECTOR_RUNTIME_VERSION) {
			fprintf(stderr, "director command protocol mismatch\n");
			break;
		}
		switch (msg.type) {
		case DIRECTOR_WIRE_RESUME:
			kind = DIRECTOR_COMMAND_RESUME;
			break;
		case DIRECTOR_WIRE_PAUSE:
			kind = DIRECTOR_COMMAND_PAUSE;
			break;
		case DIRECTOR_WIRE_SHUTDOWN:
			kind = DIRECTOR_COMMAND_SHUTDOWN;
			break;
		default:
			dhyve_log_det(DHYVE_LOG_VMEXIT,
			    "director unknown command type=%u", msg.type);
			continue;
		}

		pthread_mutex_lock(&director_runtime.lock);
		while (director_runtime.command_kind != DIRECTOR_COMMAND_NONE &&
		    !director_runtime.reader_failed)
			pthread_cond_wait(&director_runtime.cond,
			    &director_runtime.lock);
		if (director_runtime.reader_failed) {
			pthread_mutex_unlock(&director_runtime.lock);
			break;
		}
		director_runtime.command = msg;
		director_runtime.command_kind = kind;
		if (kind == DIRECTOR_COMMAND_PAUSE &&
		    director_runtime_should_interrupt(&msg, kind)) {
			director_runtime.pause_pending = true;
		}
		if (kind == DIRECTOR_COMMAND_SHUTDOWN &&
		    director_runtime_should_interrupt(&msg, kind)) {
			director_runtime.shutdown_pending = true;
			if (fbsdrun_suspendcpu(0) != 0)
				director_runtime.reader_failed = true;
		}
		pthread_cond_broadcast(&director_runtime.cond);
		pthread_mutex_unlock(&director_runtime.lock);
	}

	pthread_mutex_lock(&director_runtime.lock);
	director_runtime.reader_failed = true;
	pthread_cond_broadcast(&director_runtime.cond);
	pthread_mutex_unlock(&director_runtime.lock);
	return (NULL);
}

static int
director_runtime_wait_for_command(struct director_wire_msg *msg,
	    enum director_command_kind *kind)
{

	pthread_mutex_lock(&director_runtime.lock);
	while (director_runtime.command_kind == DIRECTOR_COMMAND_NONE &&
	    !director_runtime.reader_failed)
		pthread_cond_wait(&director_runtime.cond, &director_runtime.lock);
	if (director_runtime.reader_failed) {
		pthread_mutex_unlock(&director_runtime.lock);
		return (-1);
	}
	*msg = director_runtime.command;
	*kind = director_runtime.command_kind;
	director_runtime.command_kind = DIRECTOR_COMMAND_NONE;
	pthread_cond_broadcast(&director_runtime.cond);
	pthread_mutex_unlock(&director_runtime.lock);
	return (0);
}

static bool
director_runtime_should_interrupt(struct director_wire_msg *msg __unused,
	    enum director_command_kind kind)
{
	struct director_stop_state *stop;

	stop = &director_runtime.stop;
	if (stop->pending)
		return (false);

	return (kind == DIRECTOR_COMMAND_PAUSE ||
	    kind == DIRECTOR_COMMAND_SHUTDOWN);
}

static int
director_runtime_restore_stop(void)
{
	const char *kind_str, *value;
	struct director_stop_state *stop;
	char *end;
	unsigned long long ull;

	kind_str = get_config_value("dhyve.director.restore.kind");
	if (kind_str == NULL || kind_str[0] == '\0')
		return (0);

	stop = &director_runtime.stop;
	memset(stop, 0, sizeof(*stop));
	stop->pending = true;
	stop->host_pause = false;
	if (strcmp(kind_str, "ready") == 0)
		stop->kind = DIRECTOR_STOP_READY;
	else if (strcmp(kind_str, "stopped") == 0)
		stop->kind = DIRECTOR_STOP_PROBE;
	else if (strcmp(kind_str, "fence") == 0)
		stop->kind = DIRECTOR_STOP_FENCE;
	else {
		fprintf(stderr, "invalid director restore kind: %s\n", kind_str);
		return (-1);
	}

#define	PARSE_RESTORE_U64(_field, _key) do { \
	value = get_config_value(_key); \
	if (value == NULL || value[0] == '\0') { \
		fprintf(stderr, "missing director restore field: %s\n", _key); \
		return (-1); \
	} \
	end = NULL; \
	ull = strtoull(value, &end, 0); \
	if (end == value || *end != '\0') { \
		fprintf(stderr, "invalid director restore field %s=%s\n", \
		    _key, value); \
		return (-1); \
	} \
	stop->_field = ull; \
} while (0)

	PARSE_RESTORE_U64(stop_seq, "dhyve.director.restore.stop_seq");
	PARSE_RESTORE_U64(branch_count, "dhyve.director.restore.branch_count");
	PARSE_RESTORE_U64(vtime_ns, "dhyve.director.restore.vtime_ns");
	PARSE_RESTORE_U64(probe_id, "dhyve.director.restore.probe_id");
	PARSE_RESTORE_U64(arg0, "dhyve.director.restore.probe_arg0");
	PARSE_RESTORE_U64(vcpu_id, "dhyve.director.restore.vcpu_id");
	director_runtime.next_stop_seq = stop->stop_seq + 1;

	if (director_runtime_handle_stop() != VMEXIT_CONTINUE)
		return (-1);

	return (0);
}

int
director_runtime_inject_pause_trap(void)
{
	struct vcpu *vcpu;
	int error;

	vcpu = fbsdrun_vcpu(0);
	if (vcpu == NULL) {
		fprintf(stderr, "director runtime: no vcpu 0 for pause trap\n");
		return (-1);
	}

	error = vm_inject_exception(vcpu, IDT_DB, 0, 0, 0);
	if (error != 0) {
		fprintf(stderr,
		    "director runtime: failed to inject pause trap: %d\n",
		    error);
		return (-1);
	}

	return (0);
}

bool
director_runtime_log_pattern_matched(void)
{

	return (director_runtime.enabled && director_runtime.log_pattern_matched);
}

enum director_stop_kind
director_runtime_get_log_pattern_kind(void)
{

	return (director_runtime.log_pattern_kind);
}

void
director_runtime_clear_log_pattern(void)
{

	director_runtime.log_pattern_matched = false;
}

void
director_runtime_check_log_patterns(const char *line)
{

	if (!director_runtime.enabled)
		return;
	if (director_runtime.log_pattern_matched)
		return;

	pthread_mutex_lock(&director_runtime.lock);
	if (!director_runtime.log_pattern_matched) {
		if (director_runtime.heuristic_ready_pattern != NULL &&
		    strstr(line, director_runtime.heuristic_ready_pattern) != NULL) {
			director_runtime.log_pattern_matched = true;
			director_runtime.log_pattern_kind = DIRECTOR_STOP_READY;
		} else if (director_runtime.log_stop_pattern != NULL &&
		    strstr(line, director_runtime.log_stop_pattern) != NULL) {
			director_runtime.log_pattern_matched = true;
			director_runtime.log_pattern_kind = DIRECTOR_STOP_LOG_PATTERN;
		}
	}
	pthread_mutex_unlock(&director_runtime.lock);
}

int
director_runtime_arm_fence(struct vcpu *vcpu, uint64_t target)
{
	int error;

	if (target == 0)
		error = vm_det_fence_disarm(vcpu);
	else
		error = vm_det_fence_arm(vcpu, target);
	if (error != 0) {
		fprintf(stderr,
		    "director runtime failed to %s branch-count fence target=%lu\n",
		    target == 0 ? "disarm" : "arm", (unsigned long)target);
		return (-1);
	}

	return (0);
}
