/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
 * All rights reserved.
 */

#include <sys/types.h>

#include <stdbool.h>
#include <stdint.h>

#include "dhyve_log.h"
#include "vtime.h"

struct vtime_state vtime_global;

void
vtime_init(struct vtime_state *vts, uint64_t tsc_freq __unused)
{

	vts->vtime_ns = 0;
	vts->branch_count = 0;
	vts->tsc_current = 0;
	vts->initialized = true;

	dhyve_log_det(DHYVE_LOG_VTIME, "VTIME_INIT");
}

void
vtime_reset(struct vtime_state *vts)
{

	vts->vtime_ns = 0;
	vts->branch_count = 0;
	vts->tsc_current = 0;

	dhyve_log_det(DHYVE_LOG_VTIME, "VTIME_RESET");
}

void
vtime_sync(struct vtime_state *vts, uint64_t branch_count, uint64_t vtime_ns,
    uint64_t vtsc)
{

	vts->branch_count = branch_count;
	vts->vtime_ns = vtime_ns;
	vts->tsc_current = vtsc;
}

uint64_t
vtime_get_tsc(struct vtime_state *vts)
{

	return (vts->tsc_current);
}

uint64_t
vtime_get_ns(struct vtime_state *vts)
{

	return (vts->vtime_ns);
}

uint64_t
vtime_get_seconds(struct vtime_state *vts)
{

	return (vts->vtime_ns / 1000000000ULL);
}

uint64_t
vtime_get_branch_count(struct vtime_state *vts)
{

	return (vts->branch_count);
}

void
vtime_snapshot_save(struct vtime_state *vts, struct vtime_snapshot *snap)
{

	snap->vtime_ns = vts->vtime_ns;
	snap->branch_count = vts->branch_count;
	snap->tsc_current = vts->tsc_current;
}

void
vtime_snapshot_restore(struct vtime_state *vts, const struct vtime_snapshot *snap)
{

	vts->vtime_ns = snap->vtime_ns;
	vts->branch_count = snap->branch_count;
	vts->tsc_current = snap->tsc_current;

	dhyve_log_det(DHYVE_LOG_VTIME,
	    "VTIME_RESTORE vtime_ns=%lu branch_count=%lu tsc=%lu",
	    (unsigned long)vts->vtime_ns,
	    (unsigned long)vts->branch_count,
	    (unsigned long)vts->tsc_current);
}
