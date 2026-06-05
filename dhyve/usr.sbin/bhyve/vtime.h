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

#ifndef _VTIME_H_
#define _VTIME_H_

#include <stdbool.h>
#include <stdint.h>

struct vtime_state {
	uint64_t vtime_ns;
	uint64_t branch_count;
	uint64_t tsc_current;
	bool initialized;
};

void vtime_init(struct vtime_state *vts, uint64_t tsc_freq);
void vtime_reset(struct vtime_state *vts);
void vtime_sync(struct vtime_state *vts, uint64_t branch_count,
    uint64_t vtime_ns, uint64_t vtsc);
uint64_t vtime_get_tsc(struct vtime_state *vts);
uint64_t vtime_get_ns(struct vtime_state *vts);
uint64_t vtime_get_seconds(struct vtime_state *vts);
uint64_t vtime_get_branch_count(struct vtime_state *vts);

struct vtime_snapshot {
	uint64_t vtime_ns;
	uint64_t branch_count;
	uint64_t tsc_current;
};

void vtime_snapshot_save(struct vtime_state *vts, struct vtime_snapshot *snap);
void vtime_snapshot_restore(struct vtime_state *vts,
    const struct vtime_snapshot *snap);

extern struct vtime_state vtime_global;

#define VTIME_GET_TSC()		vtime_get_tsc(&vtime_global)
#define VTIME_GET_NS()		vtime_get_ns(&vtime_global)

#endif /* _VTIME_H_ */
