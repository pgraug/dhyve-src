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

#include <sys/param.h>
#include <sys/systm.h>
#include <sys/kernel.h>
#include <sys/malloc.h>
#include <sys/sysctl.h>

#include <machine/atomic.h>

#include "dhyve_klog.h"

static MALLOC_DEFINE(M_DHYVE_KLOG, "dhyve_klog",
    "dhyve kernel log buffers");

static uint32_t dhyve_klog_entries = DHYVE_KLOG_DEFAULT_ENTRIES;

SYSCTL_DECL(_hw_vmm);

SYSCTL_UINT(_hw_vmm, OID_AUTO, klog_entries, CTLFLAG_RWTUN,
    &dhyve_klog_entries, 0,
    "Number of klog ring buffer entries per VM (set before VM creation)");

struct dhyve_klog *
dhyve_klog_create(uint32_t num_entries)
{
	struct dhyve_klog *klog;

	if (num_entries == 0)
		num_entries = dhyve_klog_entries;

	klog = malloc(sizeof(*klog), M_DHYVE_KLOG, M_WAITOK | M_ZERO);
	klog->buf = malloc(num_entries * sizeof(struct dhyve_klog_entry),
	    M_DHYVE_KLOG, M_WAITOK | M_ZERO);
	klog->size = num_entries;
	klog->windex = 0;
	klog->rindex = 0;
	klog->overflow = 0;
	klog->enabled = true;
	klog->watermark_hit = false;

	printf("dhyve_klog: created ring buffer with %u entries "
	    "(%lu MB)\n", num_entries,
	    (unsigned long)(num_entries * sizeof(struct dhyve_klog_entry))
	    / (1024 * 1024));

	return (klog);
}

void
dhyve_klog_destroy(struct dhyve_klog *klog)
{

	if (klog == NULL)
		return;

	free(klog->buf, M_DHYVE_KLOG);
	free(klog, M_DHYVE_KLOG);
}

int
dhyve_klog_read(struct dhyve_klog *klog, struct dhyve_klog_entry *out,
    uint32_t max_entries, uint32_t *overflow_out)
{
	uint32_t avail, count, i, ri;

	if (klog == NULL || out == NULL || max_entries == 0)
		return (0);

	/*
	 * Snapshot the overflow counter and reset it.
	 */
	if (overflow_out != NULL) {
		*overflow_out = atomic_readandclear_32(&klog->overflow);
	}

	/*
	 * Calculate available entries.
	 * windex may advance while we read, but we only read up to
	 * the snapshot of windex at this point.
	 */
	avail = klog->windex - klog->rindex;
	if (avail == 0)
		return (0);

	count = (avail < max_entries) ? avail : max_entries;

	ri = klog->rindex;
	for (i = 0; i < count; i++) {
		out[i] = klog->buf[(ri + i) % klog->size];
	}

	/*
	 * Advance the read index.
	 * Only one reader (the drain thread), so no atomics needed.
	 */
	klog->rindex = ri + count;

	/*
	 * Clear watermark if we've drained below threshold.
	 */
	avail = klog->windex - klog->rindex;
	if (klog->watermark_hit &&
	    avail < (klog->size * DHYVE_KLOG_WATERMARK_PCT / 100)) {
		klog->watermark_hit = false;
	}

	return (count);
}

/*
 * Return the number of unread entries.
 */
uint32_t
dhyve_klog_available(struct dhyve_klog *klog)
{

	if (klog == NULL)
		return (0);
	return (klog->windex - klog->rindex);
}

/*
 * Return true if the high-watermark has been hit.
 */
bool
dhyve_klog_watermark(struct dhyve_klog *klog)
{

	if (klog == NULL)
		return (false);
	return (klog->watermark_hit);
}
