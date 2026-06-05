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

#ifndef _DHYVE_KLOG_DRAIN_H_
#define _DHYVE_KLOG_DRAIN_H_

struct vmctx;

/*
 * Initialize klog draining.
 *
 * Enables the kernel ring buffer and allocates resources for
 * subsequent dhyve_klog_drain_sync() calls.
 *
 * Must be called after vm_open() and dhyve_log_init().
 *
 * @param ctx  VM context (for ioctl access)
 * @return 0 on success, -1 on error
 */
int	dhyve_klog_drain_start(struct vmctx *ctx);

/*
 * Synchronously drain all pending klog entries.
 *
 * Called from the main VM loop at each deterministic VM exit,
 * before userspace log lines are emitted.  This ensures that
 * kernel log entries appear in order before [det_counter] lines,
 * eliminating non-deterministic interleaving.
 *
 * Safe to call even if draining was never started.
 */
void	dhyve_klog_drain_sync(void);

/*
 * Stop klog draining.
 *
 * Performs a final drain of any remaining entries, then disables
 * the kernel ring buffer and frees resources.
 *
 * Safe to call even if draining was never started.
 */
void	dhyve_klog_drain_stop(void);

#endif /* _DHYVE_KLOG_DRAIN_H_ */
