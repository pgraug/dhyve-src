/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
 * All rights reserved.
 */

#include <sys/types.h>
#include <sys/param.h>

#include <machine/vmm.h>
#include <machine/vmm_snapshot.h>

#include <x86/apicreg.h>
#include <dev/acpica/acpi_hpet.h>

#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <vmmapi.h>

#include "det_timer.h"

#define	DET_VLAPIC_SNAP_LVT_COUNT	7
#define	DET_VHPET_SNAP_TIMER_COUNT	8
#define	DET_STATE_SNAPSHOT_BUFFER_SIZE	(40 * 1024 * 1024)

static int
	det_timer_snapshot_read_kernel_struct(struct vmctx *ctx,
    enum snapshot_req req, void **buf_out, size_t *size_out)
{
	char *buffer;
	int error;

	buffer = calloc(1, DET_STATE_SNAPSHOT_BUFFER_SIZE);
	if (buffer == NULL) {
		errno = ENOMEM;
		return (-1);
	}

	struct vm_snapshot_meta meta = {
		.dev_data = NULL,
		.dev_name = NULL,
		.dev_req = req,
		.buffer = {
			.buf_start = (uint8_t *)buffer,
			.buf_size = DET_STATE_SNAPSHOT_BUFFER_SIZE,
			.buf = (uint8_t *)buffer,
			.buf_rem = DET_STATE_SNAPSHOT_BUFFER_SIZE,
		},
		.op = VM_SNAPSHOT_SAVE,
	};

	error = vm_snapshot_req(ctx, &meta);
	if (error != 0) {
		free(buffer);
		if (error == -1)
			return (errno);
		return (error);
	}

	*buf_out = buffer;
	*size_out = meta.buffer.buf_size - meta.buffer.buf_rem;
	return (0);
}

#define	DET_READ_VALUE(_dst, _p, _end) do {	\
	if ((_p) + sizeof(_dst) > (_end))	\
		goto truncated;			\
	memcpy(&(_dst), (_p), sizeof(_dst));	\
	(_p) += sizeof(_dst);			\
} while (0)

#define	DET_SKIP_BYTES(_src, _end, _len) do {	\
	if ((_src) + (_len) > (_end))		\
		goto truncated;			\
	(_src) += (_len);			\
} while (0)

static int
	det_timer_parse_vlapic(struct vmctx *ctx, struct det_timer_state *st)
{
	const struct LAPIC *lapic;
	const uint8_t *p, *end;
	void *buf;
	size_t size;
	int error;
	uint32_t ccr;

	error = det_timer_snapshot_read_kernel_struct(ctx, STRUCT_VLAPIC,
	    &buf, &size);
	if (error != 0)
		return (error);

	lapic = buf;
	if (size < PAGE_SIZE) {
		free(buf);
		return (EINVAL);
	}
	st->vlapic_icr_timer = lapic->icr_timer;
	st->vlapic_dcr_timer = lapic->dcr_timer;

	p = (const uint8_t *)buf + PAGE_SIZE;
	end = (const uint8_t *)buf + size;
	DET_SKIP_BYTES(p, end, sizeof(uint32_t));
	DET_SKIP_BYTES(p, end, sizeof(time_t) + sizeof(uint64_t));
	DET_SKIP_BYTES(p, end, 16);
	DET_SKIP_BYTES(p, end, sizeof(int));
	DET_SKIP_BYTES(p, end,
	    sizeof(uint32_t) * DET_VLAPIC_SNAP_LVT_COUNT);
	DET_READ_VALUE(st->vlapic_det_enabled, p, end);
	DET_READ_VALUE(st->vlapic_det_vtsc, p, end);
	DET_READ_VALUE(st->vlapic_det_base_tsc, p, end);
	DET_READ_VALUE(st->vlapic_det_target, p, end);
	DET_READ_VALUE(st->vlapic_det_period_ticks, p, end);
	DET_READ_VALUE(st->vlapic_det_target_ticks, p, end);
	DET_READ_VALUE(st->vlapic_det_divisor, p, end);
	DET_READ_VALUE(ccr, p, end);
	st->vlapic_ccr = ccr;
	free(buf);
	return (0);

truncated:
	free(buf);
	return (EINVAL);
}

static int
	det_timer_parse_vatpit(struct vmctx *ctx, struct det_timer_state *st)
{
	const uint8_t *p, *end;
	void *buf;
	size_t size;
	int error, i;

	error = det_timer_snapshot_read_kernel_struct(ctx, STRUCT_VATPIT,
	    &buf, &size);
	if (error != 0)
		return (error);

	p = buf;
	end = (const uint8_t *)buf + size;
	DET_SKIP_BYTES(p, end, sizeof(time_t) + sizeof(uint64_t));
	for (i = 0; i < 3; i++) {
		int mode;

		DET_READ_VALUE(mode, p, end);
		if (i == 0)
			st->vatpit_det_mode = mode;
		if (i == 0)
			DET_READ_VALUE(st->vatpit_initial, p, end);
		else
			DET_SKIP_BYTES(p, end, sizeof(uint16_t));
		DET_SKIP_BYTES(p, end, sizeof(time_t) + sizeof(uint64_t));
		DET_SKIP_BYTES(p, end, 2 + 2 + sizeof(bool) + sizeof(uint8_t));
		DET_SKIP_BYTES(p, end, sizeof(int) * 2);
		DET_SKIP_BYTES(p, end, sizeof(time_t) + sizeof(uint64_t));
	}
	DET_READ_VALUE(st->vatpit_det_enabled, p, end);
	DET_READ_VALUE(st->vatpit_det_vtsc, p, end);
	DET_READ_VALUE(st->vatpit_det_target, p, end);
	DET_READ_VALUE(st->vatpit_det_period_ticks, p, end);
	DET_READ_VALUE(st->vatpit_det_target_ticks, p, end);
	DET_READ_VALUE(st->vatpit_det_mode, p, end);
	free(buf);
	return (0);

truncated:
	free(buf);
	return (EINVAL);
}

static int
	det_timer_parse_vhpet(struct vmctx *ctx, struct det_timer_state *st)
{
	const uint8_t *p, *end;
	void *buf;
	size_t size;
	int error, i;
	uint32_t countbase;

	error = det_timer_snapshot_read_kernel_struct(ctx, STRUCT_VHPET,
	    &buf, &size);
	if (error != 0)
		return (error);

	p = buf;
	end = (const uint8_t *)buf + size;
	DET_SKIP_BYTES(p, end, sizeof(sbintime_t));
	DET_READ_VALUE(st->vhpet_config, p, end);
	DET_READ_VALUE(st->vhpet_isr, p, end);
	DET_READ_VALUE(countbase, p, end);
	DET_READ_VALUE(st->vhpet_det_enabled, p, end);
	DET_READ_VALUE(st->vhpet_det_vtsc, p, end);
	DET_READ_VALUE(st->vhpet_det_countbase_tsc, p, end);
	for (i = 0; i < DET_VHPET_SNAP_TIMER_COUNT; i++) {
		DET_SKIP_BYTES(p, end, sizeof(uint64_t) * 2 + sizeof(uint32_t) * 2 +
		    sizeof(sbintime_t));
		if (i < 4) {
			DET_READ_VALUE(st->vhpet_timer_target[i], p, end);
			DET_READ_VALUE(st->vhpet_timer_period[i], p, end);
		} else {
			DET_SKIP_BYTES(p, end, sizeof(uint64_t) * 2);
		}
	}
	free(buf);
	return (0);

truncated:
	free(buf);
	return (EINVAL);
}

static int
	det_timer_parse_vrtc(struct vmctx *ctx, struct det_timer_state *st)
{
	const uint8_t *p, *end;
	void *buf;
	size_t size;
	int error;

	error = det_timer_snapshot_read_kernel_struct(ctx, STRUCT_VRTC,
	    &buf, &size);
	if (error != 0)
		return (error);

	p = buf;
	end = (const uint8_t *)buf + size;
	DET_SKIP_BYTES(p, end, sizeof(unsigned int) + sizeof(time_t));
	DET_SKIP_BYTES(p, end, 10);
	DET_READ_VALUE(st->vrtc_reg_a, p, end);
	DET_READ_VALUE(st->vrtc_reg_b, p, end);
	DET_READ_VALUE(st->vrtc_reg_c, p, end);
	DET_SKIP_BYTES(p, end, sizeof(uint8_t) + 36 + sizeof(uint8_t) + 77);
	DET_READ_VALUE(st->vrtc_det_enabled, p, end);
	DET_READ_VALUE(st->vrtc_det_vtsc, p, end);
	DET_READ_VALUE(st->vrtc_det_target, p, end);
	DET_READ_VALUE(st->vrtc_det_period, p, end);
	free(buf);
	return (0);

truncated:
	free(buf);
	return (EINVAL);
}

int
	det_timer_capture_state(struct vmctx *ctx, struct det_timer_state *state)
{
	int error;

	bzero(state, sizeof(*state));
	error = det_timer_parse_vlapic(ctx, state);
	if (error != 0)
		return (error);
	error = det_timer_parse_vatpit(ctx, state);
	if (error != 0)
		return (error);
	error = det_timer_parse_vhpet(ctx, state);
	if (error != 0)
		return (error);
	error = det_timer_parse_vrtc(ctx, state);
	if (error != 0)
		return (error);
	return (0);
}

static int
	det_timer_write_all(int fd, const void *buf, size_t len)
{
	const uint8_t *p;
	ssize_t nwritten;

	p = buf;
	while (len > 0) {
		nwritten = write(fd, p, len);
		if (nwritten < 0) {
			if (errno == EINTR)
				continue;
			return (-1);
		}
		if (nwritten == 0) {
			errno = EIO;
			return (-1);
		}
		p += nwritten;
		len -= nwritten;
	}
	return (0);
}

int
	det_timer_write_state_file(int fd, uint64_t branch_count,
    const struct det_timer_state *state)
{
	char buf[2048];
	int len;

	if (fd < 0)
		return (0);

	if (ftruncate(fd, 0) < 0)
		return (-1);
	if (lseek(fd, 0, SEEK_SET) < 0)
		return (-1);

	len = snprintf(buf, sizeof(buf),
	    "branch_count=%ju\n"
	    "vlapic enabled=%d vtsc=%ju base=%ju target=%ju period_ticks=%ju target_ticks=%ju div=%ju ccr=%u icr=%u dcr=%u\n"
	    "pit enabled=%d vtsc=%ju target=%ju period_ticks=%ju target_ticks=%ju mode=%d initial=%u\n"
	    "hpet enabled=%d vtsc=%ju base=%ju config=%ju isr=%ju t0=%ju p0=%ju t1=%ju p1=%ju t2=%ju p2=%ju t3=%ju p3=%ju\n"
	    "rtc enabled=%d vtsc=%ju target=%ju period=%ju rega=%u regb=%u regc=%u\n",
	    (uintmax_t)branch_count,
	    state->vlapic_det_enabled,
	    (uintmax_t)state->vlapic_det_vtsc,
	    (uintmax_t)state->vlapic_det_base_tsc,
	    (uintmax_t)state->vlapic_det_target,
	    (uintmax_t)state->vlapic_det_period_ticks,
	    (uintmax_t)state->vlapic_det_target_ticks,
	    (uintmax_t)state->vlapic_det_divisor,
	    state->vlapic_ccr,
	    state->vlapic_icr_timer,
	    state->vlapic_dcr_timer,
	    state->vatpit_det_enabled,
	    (uintmax_t)state->vatpit_det_vtsc,
	    (uintmax_t)state->vatpit_det_target,
	    (uintmax_t)state->vatpit_det_period_ticks,
	    (uintmax_t)state->vatpit_det_target_ticks,
	    state->vatpit_det_mode,
	    state->vatpit_initial,
	    state->vhpet_det_enabled,
	    (uintmax_t)state->vhpet_det_vtsc,
	    (uintmax_t)state->vhpet_det_countbase_tsc,
	    (uintmax_t)state->vhpet_config,
	    (uintmax_t)state->vhpet_isr,
	    (uintmax_t)state->vhpet_timer_target[0],
	    (uintmax_t)state->vhpet_timer_period[0],
	    (uintmax_t)state->vhpet_timer_target[1],
	    (uintmax_t)state->vhpet_timer_period[1],
	    (uintmax_t)state->vhpet_timer_target[2],
	    (uintmax_t)state->vhpet_timer_period[2],
	    (uintmax_t)state->vhpet_timer_target[3],
	    (uintmax_t)state->vhpet_timer_period[3],
	    state->vrtc_det_enabled,
	    (uintmax_t)state->vrtc_det_vtsc,
	    (uintmax_t)state->vrtc_det_target,
	    (uintmax_t)state->vrtc_det_period,
	    state->vrtc_reg_a,
	    state->vrtc_reg_b,
	    state->vrtc_reg_c);
	if (len < 0 || len >= (int)sizeof(buf)) {
		errno = EOVERFLOW;
		return (-1);
	}
	if (det_timer_write_all(fd, buf, len) != 0)
		return (-1);
	return (0);
}
