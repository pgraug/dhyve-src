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
#include <sys/ioctl.h>

#include <machine/vmm.h>
#include <machine/vmm_dev.h>

#include <string.h>

#include "vmmapi.h"
#include "internal.h"

/*
 * Enable the kernel log ring buffer for this VM.
 * Returns 0 on success, -1 on error.
 */
int
vm_klog_enable(struct vmctx *ctx)
{
	struct vm_klog_ctl ctl;

	memset(&ctl, 0, sizeof(ctl));
	ctl.cmd = DHYVE_KLOG_CTL_ENABLE;

	if (ioctl(ctx->fd, VM_KLOG_CTL, &ctl) < 0)
		return (-1);

	return (0);
}

/*
 * Disable the kernel log ring buffer for this VM.
 * Returns 0 on success, -1 on error.
 */
int
vm_klog_disable(struct vmctx *ctx)
{
	struct vm_klog_ctl ctl;

	memset(&ctl, 0, sizeof(ctl));
	ctl.cmd = DHYVE_KLOG_CTL_DISABLE;

	if (ioctl(ctx->fd, VM_KLOG_CTL, &ctl) < 0)
		return (-1);

	return (0);
}

/*
 * Bulk-read entries from the kernel ring buffer.
 *
 * @param ctx         VM context
 * @param buf         Userspace buffer to receive entries (48 bytes each)
 * @param max_entries Maximum number of entries to read
 * @param num_entries Out: number of entries actually read
 * @param overflow    Out: overflow count since last read (may be NULL)
 * @param watermark   Out: 1 if high-watermark was hit (may be NULL)
 *
 * Returns 0 on success, -1 on error.
 */
int
vm_klog_read(struct vmctx *ctx, void *buf, uint32_t max_entries,
    uint32_t *num_entries, uint32_t *overflow, uint32_t *watermark)
{
	struct vm_klog_read kr;

	memset(&kr, 0, sizeof(kr));
	kr.buf = (uint64_t)(uintptr_t)buf;
	kr.max_entries = max_entries;

	if (ioctl(ctx->fd, VM_KLOG_READ, &kr) < 0)
		return (-1);

	if (num_entries != NULL)
		*num_entries = kr.num_entries;
	if (overflow != NULL)
		*overflow = kr.overflow;
	if (watermark != NULL)
		*watermark = kr.watermark;

	return (0);
}

/*
 * Query the klog status without reading entries.
 *
 * @param ctx      VM context
 * @param result   Out: query result (implementation-defined)
 *
 * Returns 0 on success, -1 on error.
 */
int
vm_klog_query(struct vmctx *ctx, uint32_t *result)
{
	struct vm_klog_ctl ctl;

	memset(&ctl, 0, sizeof(ctl));
	ctl.cmd = DHYVE_KLOG_CTL_QUERY;

	if (ioctl(ctx->fd, VM_KLOG_CTL, &ctl) < 0)
		return (-1);

	if (result != NULL)
		*result = ctl.result;

	return (0);
}
