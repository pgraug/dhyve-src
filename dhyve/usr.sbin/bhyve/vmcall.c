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

#include <machine/vmm.h>

#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <vmmapi.h>

#include "bhyverun.h"
#include "config.h"
#include "debug.h"
#include "director_runtime.h"
#include "dhyve_log.h"
#include "vmcall.h"
#include "vmexit.h"

static int
vmcall_return(struct vcpu *vcpu, struct vm_exit *vme, uint64_t rax)
{
	int error;

	error = vm_set_register(vcpu, VM_REG_GUEST_RAX, rax);
	assert(error == 0);
	error = vm_set_register(vcpu, VM_REG_GUEST_RIP,
	    vme->rip + vme->inst_length);
	assert(error == 0);

	return (VMEXIT_CONTINUE);
}

static void
vmcall_advance(struct vcpu *vcpu, struct vm_exit *vme, uint64_t rax)
{
	int error;

	error = vm_set_register(vcpu, VM_REG_GUEST_RAX, rax);
	assert(error == 0);
	error = vm_set_register(vcpu, VM_REG_GUEST_RIP,
	    vme->rip + vme->inst_length);
	assert(error == 0);
}

/*
 * Handle VMCALL_EXIT - guest requests clean shutdown.
 * RBX = exit code (0 = success)
 */
static int
vmcall_exit(struct vmctx *ctx __unused, struct vcpu *vcpu __unused,
    struct vm_exit *vme)
{
	uint64_t exit_code;

	exit_code = vme->u.vmcall.rbx;

	dhyve_log_det(DHYVE_LOG_VMCALL, "VMCALL_EXIT: code=%lu",
	    (unsigned long)exit_code);

	return (VMEXIT_HALT);
}

static int
vmcall_probe(struct vmctx *ctx __unused, struct vcpu *vcpu,
    struct vm_exit *vme, enum director_stop_kind kind)
{
	uint64_t probe_id;
	uint64_t arg0;
	uint64_t arg1;
	uint64_t arg2;
	int error;

	if (!director_runtime_enabled())
		return (vmcall_return(vcpu, vme, VMCALL_ERR_INVALID));

	probe_id = vme->u.vmcall.rbx;
	arg0 = vme->u.vmcall.rcx;
	arg1 = vme->u.vmcall.rdx;
	arg2 = vme->u.vmcall.rdi;
	if (kind == DIRECTOR_STOP_PROBE &&
	    !director_runtime_should_stop_probe(probe_id)) {
		dhyve_log_det(DHYVE_LOG_VMCALL,
		    "VMCALL_STOP ignored: probe_id=%lu target_probe_id active",
		    (unsigned long)probe_id);
		vmcall_advance(vcpu, vme, VMCALL_SUCCESS);
		return (VMEXIT_CONTINUE);
	}
	error = director_runtime_record_stop(kind, vcpu_id(vcpu), vme,
	    probe_id, arg0, arg1, arg2);
	if (error != 0)
		return (vmcall_return(vcpu, vme, VMCALL_ERR_INVALID));

	dhyve_log_det(DHYVE_LOG_VMCALL,
	    "%s: probe_id=%lu arg0=%lu arg1=%lu arg2=%lu branch_count=%lu",
	    kind == DIRECTOR_STOP_READY ? "VMCALL_READY" : "VMCALL_STOP",
	    (unsigned long)probe_id, (unsigned long)arg0,
	    (unsigned long)arg1, (unsigned long)arg2,
	    (unsigned long)vme->branch_count_total);

	vmcall_advance(vcpu, vme, VMCALL_SUCCESS);
	return (VMEXIT_DIRECTOR_STOP);
}

/*
 * Handle unknown VMCALL - return error.
 */
static int
vmcall_unknown(struct vmctx *ctx __unused, struct vcpu *vcpu,
    struct vm_exit *vme)
{
	dhyve_log_det(DHYVE_LOG_VMCALL, "Unknown VMCALL: rax=%#lx",
	    vme->u.vmcall.rax);

	return (vmcall_return(vcpu, vme, VMCALL_ERR_UNKNOWN));
}

/*
 * Main VMCALL exit handler.
 */
int
vmexit_vmcall(struct vmctx *ctx, struct vcpu *vcpu, struct vm_run *vmrun)
{
	struct vm_exit *vme;
	uint64_t call_nr;

	vme = vmrun->vm_exit;
	call_nr = vme->u.vmcall.rax;

	DHYVE_LOG_VMCALL_ENTRY(call_nr, vme->u.vmcall.rbx,
	    vme->u.vmcall.rcx, vme->u.vmcall.rdx);

	switch (call_nr) {
	case VMCALL_EXIT:
		return (vmcall_exit(ctx, vcpu, vme));
	case VMCALL_READY:
		return (vmcall_probe(ctx, vcpu, vme, DIRECTOR_STOP_READY));
	case VMCALL_STOP:
		return (vmcall_probe(ctx, vcpu, vme, DIRECTOR_STOP_PROBE));
	default:
		return (vmcall_unknown(ctx, vcpu, vme));
	}
}
