/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2014, Neel Natu (neel@freebsd.org)
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice unmodified, this list of conditions, and the following
 *    disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR ``AS IS'' AND ANY EXPRESS OR
 * IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES
 * OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.
 * IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY DIRECT, INDIRECT,
 * INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT
 * NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
 * DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
 * THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
 * (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
 * THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
 */

#include <sys/cdefs.h>
#include "opt_bhyve_snapshot.h"

#include <sys/param.h>
#include <sys/lock.h>
#include <sys/queue.h>
#include <sys/kernel.h>
#include <sys/malloc.h>
#include <sys/mutex.h>
#include <sys/systm.h>

#include <machine/vmm.h>
#include <machine/vmm_snapshot.h>

#include "vpmtmr.h"

/*
 * The ACPI Power Management timer is a free-running 24- or 32-bit
 * timer with a frequency of 3.579545MHz
 *
 * This implementation will be 32-bits
 */

#define PMTMR_FREQ	3579545  /* 3.579545MHz */

/*
 * dhyve: deterministic PM timer timebase.
 */
#define	VPMTMR_DET_TSC_FREQ	2000000000ULL

struct vpmtmr {
	struct mtx	mtx;
	bool		det_enabled;
	uint64_t	det_vtsc;
	sbintime_t	freq_sbt;
	sbintime_t	baseuptime;
	uint32_t	baseval;
};

static MALLOC_DEFINE(M_VPMTMR, "vpmtmr", "bhyve virtual acpi timer");

#define	VPMTMR_LOCK(vpmtmr)		mtx_lock_spin(&((vpmtmr)->mtx))
#define	VPMTMR_UNLOCK(vpmtmr)		mtx_unlock_spin(&((vpmtmr)->mtx))

struct vpmtmr *
vpmtmr_init(struct vm *vm)
{
	struct vpmtmr *vpmtmr;
	struct bintime bt;

	vpmtmr = malloc(sizeof(struct vpmtmr), M_VPMTMR, M_WAITOK | M_ZERO);
	mtx_init(&vpmtmr->mtx, "vpmtmr", NULL, MTX_SPIN);
	vpmtmr->baseuptime = sbinuptime();
	vpmtmr->baseval = 0;

	FREQ2BT(PMTMR_FREQ, &bt);
	vpmtmr->freq_sbt = bttosbt(bt);

	return (vpmtmr);
}

void
vpmtmr_cleanup(struct vpmtmr *vpmtmr)
{

	mtx_destroy(&vpmtmr->mtx);
	free(vpmtmr, M_VPMTMR);
}

void
vpmtmr_set_det_timer(struct vpmtmr *vpmtmr, bool enable)
{

	VPMTMR_LOCK(vpmtmr);
	vpmtmr->det_enabled = enable;
	vpmtmr->det_vtsc = 0;
	VPMTMR_UNLOCK(vpmtmr);
}

void
vpmtmr_update_det_tsc(struct vpmtmr *vpmtmr, uint64_t vtsc)
{

	VPMTMR_LOCK(vpmtmr);
	vpmtmr->det_vtsc = vtsc;
	VPMTMR_UNLOCK(vpmtmr);
}

int
vpmtmr_handler(struct vm *vm, bool in, int port, int bytes, uint32_t *val)
{
	struct vpmtmr *vpmtmr;
	uint64_t ticks;
	sbintime_t now, delta;

	if (!in || bytes != 4)
		return (-1);

	vpmtmr = vm_pmtmr(vm);
	VPMTMR_LOCK(vpmtmr);

	if (vpmtmr->det_enabled) {
		ticks = (vpmtmr->det_vtsc * PMTMR_FREQ) /
		    VPMTMR_DET_TSC_FREQ;
		*val = vpmtmr->baseval + (uint32_t)ticks;
	} else {
		/*
		 * No locking needed because 'baseuptime' and 'baseval' are
		 * written only during initialization.
		 */
		now = sbinuptime();
		delta = now - vpmtmr->baseuptime;
		KASSERT(delta >= 0, ("vpmtmr_handler: uptime went backwards: "
		    "%#lx to %#lx", vpmtmr->baseuptime, now));
		*val = vpmtmr->baseval + delta / vpmtmr->freq_sbt;
	}
	VPMTMR_UNLOCK(vpmtmr);

	return (0);
}

#ifdef BHYVE_SNAPSHOT
int
vpmtmr_snapshot(struct vpmtmr *vpmtmr, struct vm_snapshot_meta *meta)
{
	int ret;

	ret = 0;

	SNAPSHOT_VAR_OR_LEAVE(vpmtmr->det_enabled, meta, ret, done);
	SNAPSHOT_VAR_OR_LEAVE(vpmtmr->det_vtsc, meta, ret, done);
	SNAPSHOT_VAR_OR_LEAVE(vpmtmr->baseval, meta, ret, done);

done:
	return (ret);
}
#endif
