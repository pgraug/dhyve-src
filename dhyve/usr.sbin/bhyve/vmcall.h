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

#ifndef _VMCALL_H_
#define	_VMCALL_H_

/*
 * dhyve VMCALL hypercall numbers.
 */
#define	VMCALL_EXIT		0x00FF	/* Guest requests clean shutdown */
#define	VMCALL_READY		0x0100	/* Guest signals director readiness */
#define	VMCALL_STOP		0x0101	/* Guest requests director stop */

/*
 * VMCALL error codes returned in RAX.
 */
#define	VMCALL_SUCCESS		0
#define	VMCALL_ERR_UNKNOWN	(-1)	/* Unknown hypercall number */
#define	VMCALL_ERR_INVALID	(-2)	/* Invalid arguments */
#define	VMCALL_ERR_NOMEM	(-3)	/* Memory error */

struct vmctx;
struct vcpu;
struct vm_run;

/*
 * VMCALL exit handler.
 * Called when guest executes VMCALL instruction.
 */
int	vmexit_vmcall(struct vmctx *ctx, struct vcpu *vcpu,
	    struct vm_run *vmrun);

#endif /* _VMCALL_H_ */
