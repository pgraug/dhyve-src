/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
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

#ifndef _VMX_DET_H_
#define	_VMX_DET_H_

#include <sys/types.h>

#include "vmx.h"

struct vcpu;
struct vlapic;

uint64_t	vmx_det_vtsc_read(struct vmx_vcpu *vcpu);
uint64_t	vmx_det_vtsc_peek(struct vmx_vcpu *vcpu);
uint64_t	vmx_det_advance_tsc_read(struct vmx_vcpu *vcpu);
uint64_t	vmx_det_advance_vtsc(struct vmx_vcpu *vcpu,
		    uint64_t target_vtsc);

int		vmx_det_fence_arm(struct vcpu *vcpu, uint64_t target);
void		vmx_det_fence_disarm(struct vcpu *vcpu);

uint64_t	vmx_det_vtime(struct vmx_vcpu *vcpu);
bool		vmx_det_timer_check_all_fired(struct vmx_vcpu *vcpu,
		    struct vlapic *vlapic);
void		vmx_det_timer_check_all(struct vmx_vcpu *vcpu,
		    struct vlapic *vlapic);
void		vmx_det_sync_time_devices(struct vmx_vcpu *vcpu,
		    struct vlapic *vlapic);
uint64_t	vmx_det_fast_forward(struct vmx_vcpu *vcpu,
		    struct vlapic *vlapic, uint64_t target_vtsc);
void		vmx_det_timer_fence_refresh(struct vmx_vcpu *vcpu,
		    struct vlapic *vlapic, bool vmcs_loaded);
void		vmx_det_fence_nmi_fire(struct vmx_vcpu *vcpu);
void		vmx_det_vmcs_sync_fence(struct vmx_vcpu *vcpu,
		    bool vmcs_loaded);
uint64_t	vmx_det_next_timer_target(struct vmx_vcpu *vcpu,
		    struct vlapic *vlapic);
bool		vmx_det_fence_is_timer_kind(enum vmx_det_fence_kind kind);

#endif	/* _VMX_DET_H_ */
