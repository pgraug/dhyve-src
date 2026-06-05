/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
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

#ifndef _VMX_H_
#define	_VMX_H_

#include <sys/time.h>

#include <vm/vm.h>
#include <vm/pmap.h>

#include "vmcs.h"
#include "x86.h"
#include "../dhyve_klog.h"

struct pmap;
struct vmx;

struct vmxctx {
	register_t	guest_rdi;		/* Guest state */
	register_t	guest_rsi;
	register_t	guest_rdx;
	register_t	guest_rcx;
	register_t	guest_r8;
	register_t	guest_r9;
	register_t	guest_rax;
	register_t	guest_rbx;
	register_t	guest_rbp;
	register_t	guest_r10;
	register_t	guest_r11;
	register_t	guest_r12;
	register_t	guest_r13;
	register_t	guest_r14;
	register_t	guest_r15;
	register_t	guest_cr2;
	register_t	guest_dr0;
	register_t	guest_dr1;
	register_t	guest_dr2;
	register_t	guest_dr3;
	register_t	guest_dr6;

	register_t	host_r15;		/* Host state */
	register_t	host_r14;
	register_t	host_r13;
	register_t	host_r12;
	register_t	host_rbp;
	register_t	host_rsp;
	register_t	host_rbx;
	register_t	host_dr0;
	register_t	host_dr1;
	register_t	host_dr2;
	register_t	host_dr3;
	register_t	host_dr6;
	register_t	host_dr7;
	uint64_t	host_debugctl;
	int		host_tf;

	int		inst_fail_status;

	/*
	 * The pmap needs to be deactivated in vmx_enter_guest()
	 * so keep a copy of the 'pmap' in each vmxctx.
	 */
	struct pmap	*pmap;
};

struct vmxcap {
	int	set;
	uint32_t proc_ctls;
	uint32_t proc_ctls2;
	uint32_t exc_bitmap;
};

struct vmxstate {
	uint64_t nextrip;	/* next instruction to be executed by guest */
	int	lastcpu;	/* host cpu that this 'vcpu' last ran on */
	uint16_t vpid;
};

struct apic_page {
	uint32_t reg[PAGE_SIZE / 4];
};
CTASSERT(sizeof(struct apic_page) == PAGE_SIZE);

/* Posted Interrupt Descriptor (described in section 29.6 of the Intel SDM) */
enum vmx_det_fence_kind {
	VMX_DET_FENCE_NONE = 0,
	VMX_DET_FENCE_USER,
	VMX_DET_FENCE_TIMER,
};

/* Index into the 'guest_msrs[]' array */
enum {
	IDX_MSR_LSTAR,
	IDX_MSR_CSTAR,
	IDX_MSR_STAR,
	IDX_MSR_SF_MASK,
	IDX_MSR_KGSBASE,
	IDX_MSR_PAT,
	IDX_MSR_TSC_AUX,
	GUEST_MSR_NUM		/* must be the last enumeration */
};

struct vmx_vcpu {
	struct vmx	*vmx;
	struct vcpu	*vcpu;
	struct vmcs	*vmcs;
	struct apic_page *apic_page;
	uint64_t	guest_msrs[GUEST_MSR_NUM];
	struct vmxctx	ctx;
	struct vmxcap	cap;
	struct vmxstate	state;
	struct vm_mtrr  mtrr;
	int		vcpuid;

	/*
	 * dhyve: Conditional branch counting for deterministic virtual
	 * time.  We use IA32_PMC0 with BR_INST_RETIRED.CONDITIONAL to
	 * count guest conditional branches with zero host overhead.
	 */
#define	PMC_MSR_COUNT	3	/* Number of PMC MSR entries (normal) */
#define	PMC_MSR_COUNT_MAX 4	/* With fence OVF_CTRL entry */
	struct msr_entry *pmc_msr_area;		/* VMCS MSR load/store area */
	struct msr_entry *pmc_exit_msr_area;	/* VM-exit MSR-load area */
	uint64_t	pmc_mask;		/* Host architectural PMC width mask */
	uint64_t	branch_count_total;	/* Total cond branches retired */
	uint64_t	pmc_last_count;		/* Last PMC0 value (for delta) */
	bool		pmc_enabled;		/* PMC counting enabled */

	/*
	 * dhyve: In-kernel deterministic timekeeping.
	 */
	uint64_t	det_tsc_per_branch_x1000;
	uint64_t	det_tsc_skip_offset;
	uint64_t	det_tsc_read_offset;
	uint64_t	det_tsc_reads_total;
	uint64_t	det_rdtsc_last_branch;
	uint64_t	det_rdtsc_last_rip;
	uint64_t	det_rdtsc_last_userspace_branch;
	uint64_t	det_rdtsc_last_userspace_flags;
	uint64_t	det_rdtsc_batch_first_branch;
	uint64_t	det_rdtsc_batch_first_rip;
	uint64_t	det_rdtsc_batch_last_rip;
	uint32_t	det_rdtsc_batch_count;
	uint64_t	det_rdtsc_batch_start_prev_userspace_branch;
	uint64_t	det_rdtsc_batch_start_delta_userspace;
	uint64_t	det_rdtsc_batch_start_flags;
	bool		det_force_next_rdtsc_userspace;
	bool		det_rdtsc_last_timer_fired;
	uint64_t	det_rdtsc_last_intr_flags;
	uint16_t	det_rdtsc_last_intr_status;
	uint32_t	det_rdtsc_last_guest_intr_block;

	/*
	 * dhyve: Host wall-clock heartbeat.
	 */
	struct bintime	det_heartbeat_start;	/* When det mode started */
	uint64_t	det_heartbeat_last_sec;	/* Last emitted second */

	/*
	 * dhyve: Branch-count fences.
	 */
#define	DET_FENCE_SKID_BUDGET	512ULL
#define	DET_TIMER_FENCE_SKID_BUDGET	64ULL
	uint64_t	det_fence_user_target; /* userspace-requested target */
	uint64_t	det_timer_fence_vtsc_target; /* next timer target in vTSC */
	uint64_t	det_timer_fence_branch_target; /* cached branch target */
	uint64_t	det_fence_target;	/* armed target; 0 = disarmed */
	enum vmx_det_fence_kind det_fence_kind;
	bool		det_fence_stepping;	/* MTF single-step phase active */
	bool		det_fence_nmi_armed;	/* PMC countdown + LVTPC active */
	volatile u_int	det_fence_nmi_claimed;	/* host NMI handler saw overflow */
	uint32_t	det_fence_saved_lvtpc;	/* saved host LVTPC register */
};

static __inline bool
vmx_det_vtsc_active(struct vmx_vcpu *vcpu)
{

	return (vcpu->pmc_enabled && vcpu->det_tsc_per_branch_x1000 != 0);
}

static __inline uint64_t
vmx_det_branch_vtsc(struct vmx_vcpu *vcpu)
{

	return (vcpu->branch_count_total * vcpu->det_tsc_per_branch_x1000 /
	    1000);
}

static __inline uint64_t
vmx_det_timer_vtsc(struct vmx_vcpu *vcpu)
{

	return (vmx_det_branch_vtsc(vcpu) + vcpu->det_tsc_skip_offset);
}

static __inline uint64_t
vmx_det_vtsc(struct vmx_vcpu *vcpu)
{

	return (vmx_det_timer_vtsc(vcpu) +
	    vcpu->det_tsc_read_offset);
}

/* virtual machine softc */
struct vmx {
	struct vm	*vm;
	char		*msr_bitmap;
	uint64_t	eptp;
	long		eptgen[MAXCPU];		/* cached pmap->pm_eptgen */
	pmap_t		pmap;
};

extern bool vmx_have_msr_tsc_aux;

#define	VMX_CTR0(vcpu, format)						\
	VCPU_CTR0((vcpu)->vmx->vm, (vcpu)->vcpuid, format)

#define	VMX_CTR1(vcpu, format, p1)					\
	VCPU_CTR1((vcpu)->vmx->vm, (vcpu)->vcpuid, format, p1)

#define	VMX_CTR2(vcpu, format, p1, p2)					\
	VCPU_CTR2((vcpu)->vmx->vm, (vcpu)->vcpuid, format, p1, p2)

#define	VMX_CTR3(vcpu, format, p1, p2, p3)				\
	VCPU_CTR3((vcpu)->vmx->vm, (vcpu)->vcpuid, format, p1, p2, p3)

#define	VMX_CTR4(vcpu, format, p1, p2, p3, p4)				\
	VCPU_CTR4((vcpu)->vmx->vm, (vcpu)->vcpuid, format, p1, p2, p3, p4)

#define	VMX_GUEST_VMEXIT	0
#define	VMX_VMRESUME_ERROR	1
#define	VMX_VMLAUNCH_ERROR	2
int	vmx_enter_guest(struct vmxctx *ctx, struct vmx *vmx, int launched);
void	vmx_call_isr(uintptr_t entry);

u_long	vmx_fix_cr0(u_long cr0);
u_long	vmx_fix_cr4(u_long cr4);

int	vmx_set_tsc_offset(struct vmx_vcpu *vcpu, uint64_t offset);

extern char	vmx_exit_guest[];
extern char	vmx_exit_guest_flush_rsb[];

#endif
