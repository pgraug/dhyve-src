/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2014 Tycho Nightingale <tycho.nightingale@pluribusnetworks.com>
 * Copyright (c) 2011 NetApp, Inc.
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
 * THIS SOFTWARE IS PROVIDED BY NETAPP, INC ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED.  IN NO EVENT SHALL NETAPP, INC OR CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

#ifndef _VATPIT_H_
#define	_VATPIT_H_

#include <x86/timerreg.h>

#define	NMISC_PORT	0x61

struct vatpit;
struct vm;
struct vm_snapshot_meta;

struct vatpit *vatpit_init(struct vm *vm);
void vatpit_cleanup(struct vatpit *vatpit);

int vatpit_handler(struct vm *vm, bool in, int port, int bytes, uint32_t *eax);
int vatpit_nmisc_handler(struct vm *vm, bool in, int port, int bytes,
    uint32_t *eax);

/* dhyve: Deterministic PIT timer */
void vatpit_set_det_timer(struct vatpit *vatpit, bool enable);
bool vatpit_det_timer_check(struct vatpit *vatpit, uint64_t branch_count,
	uint64_t vtsc);
void vatpit_update_det_tsc(struct vatpit *vatpit, uint64_t vtsc);
uint64_t vatpit_det_timer_target(struct vatpit *vatpit);
void vatpit_det_timer_state(struct vatpit *vatpit, uint64_t *vtsc,
	uint64_t *target, uint64_t *period_ticks, uint64_t *target_ticks,
	int *mode, uint16_t *initial, bool *enabled);

#ifdef BHYVE_SNAPSHOT
int vatpit_snapshot(struct vatpit *vatpit, struct vm_snapshot_meta *meta);
int vatpit_restore_time(struct vatpit *vatpit);
#endif

#endif	/* _VATPIT_H_ */
