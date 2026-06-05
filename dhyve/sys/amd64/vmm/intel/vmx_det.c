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

#include <sys/cdefs.h>
__FBSDID("$FreeBSD$");

#include <sys/param.h>
#include <sys/systm.h>
#include <sys/kernel.h>
#include <sys/types.h>

#include <vm/vm.h>
#include <vm/pmap.h>

#include <machine/cpufunc.h>
#include <machine/md_var.h>
#include <machine/segments.h>
#include <machine/smp.h>
#include <machine/specialreg.h>
#include <machine/vmparam.h>
#include <machine/vmm.h>
#include <machine/vmm_dev.h>

#include <x86/apicreg.h>
#include <x86/apicvar.h>
#include <x86/x86_var.h>

#include "dhyve_klog.h"
#include "vatpit.h"
#include "vhpet.h"
#include "vlapic.h"
#include "vlapic_priv.h"
#include "vmx_cpufunc.h"
#include "vmx.h"
#include "vmx_controls.h"
#include "vmcs.h"
#include "vrtc.h"
#include "vpmtmr.h"
#include "vmx_det.h"

static int	vmx_det_fence_rearm(struct vmx_vcpu *vcpu,
		    uint64_t target, enum vmx_det_fence_kind kind);
static int	vmx_det_fence_rearm_loaded(struct vmx_vcpu *vcpu,
		    uint64_t target, enum vmx_det_fence_kind kind);
static int	vmx_det_fence_rearm_internal(struct vmx_vcpu *vcpu,
		    uint64_t target, enum vmx_det_fence_kind kind,
		    bool vmcs_loaded);

uint64_t
vmx_det_vtsc_peek(struct vmx_vcpu *vcpu)
{

	KASSERT(vmx_det_vtsc_active(vcpu), ("deterministic TSC inactive"));
	return (vmx_det_vtsc(vcpu));
}

uint64_t
vmx_det_advance_tsc_read(struct vmx_vcpu *vcpu)
{

	KASSERT(vmx_det_vtsc_active(vcpu), ("deterministic TSC inactive"));

	vcpu->det_tsc_read_offset++;
	vcpu->det_tsc_reads_total++;
	return (vmx_det_vtsc(vcpu));
}

uint64_t
vmx_det_advance_vtsc(struct vmx_vcpu *vcpu, uint64_t target_vtsc)
{
	uint64_t current_vtsc;

	KASSERT(vmx_det_vtsc_active(vcpu), ("deterministic TSC inactive"));

	current_vtsc = vmx_det_timer_vtsc(vcpu);
	if (target_vtsc <= current_vtsc)
		return (0);

	vcpu->det_tsc_skip_offset += target_vtsc - current_vtsc;
	return (current_vtsc);
}

void
vmx_det_sync_time_devices(struct vmx_vcpu *vcpu, struct vlapic *vlapic)
{
	uint64_t vtsc;
	struct vm *vm;

	vm = vcpu->vmx->vm;
	vtsc = vmx_det_timer_vtsc(vcpu);
	vlapic->det_vtsc = vtsc;
	vatpit_update_det_tsc(vm_atpit(vm), vtsc);
	vpmtmr_update_det_tsc(vm_pmtmr(vm), vtsc);
	vrtc_update_det_tsc(vm_rtc(vm), vtsc);
	vhpet_update_det_tsc(vm_hpet(vm), vtsc);
}

uint64_t
vmx_det_vtsc_read(struct vmx_vcpu *vcpu)
{
	struct vlapic *vl;

	KASSERT(vmx_det_vtsc_active(vcpu), ("deterministic TSC inactive"));

	vl = vm_lapic(vcpu->vcpu);
	if (vcpu->det_fence_user_target != 0 &&
	    vcpu->branch_count_total >= vcpu->det_fence_user_target)
		vcpu->det_rdtsc_last_timer_fired = false;
	else
		vcpu->det_rdtsc_last_timer_fired =
		    vmx_det_timer_check_all_fired(vcpu, vl);
	return (vmx_det_advance_tsc_read(vcpu));
}

uint64_t
vmx_det_vtime(struct vmx_vcpu *vcpu)
{

	return (vmx_det_vtsc(vcpu) / 2);
}

bool
vmx_det_fence_is_timer_kind(enum vmx_det_fence_kind kind)
{

	return (kind == VMX_DET_FENCE_TIMER);
}

void
vmx_det_timer_check_all(struct vmx_vcpu *vcpu, struct vlapic *vlapic)
{
	struct vm *vm;

	vm = vcpu->vmx->vm;
	vmx_det_sync_time_devices(vcpu, vlapic);
	vlapic_det_timer_check(vlapic, vcpu->branch_count_total,
	    vlapic->det_vtsc);
	vatpit_det_timer_check(vm_atpit(vm), vcpu->branch_count_total,
	    vlapic->det_vtsc);
	vrtc_det_timer_check(vm_rtc(vm), vlapic->det_vtsc);
	vhpet_det_timer_check(vm_hpet(vm), vcpu->branch_count_total,
	    vlapic->det_vtsc);
}

bool
vmx_det_timer_check_all_fired(struct vmx_vcpu *vcpu, struct vlapic *vlapic)
{
	struct vm *vm;
	bool fired;

	vm = vcpu->vmx->vm;
	vmx_det_sync_time_devices(vcpu, vlapic);
	fired = false;
	fired |= vlapic_det_timer_check(vlapic, vcpu->branch_count_total,
	    vlapic->det_vtsc);
	fired |= vatpit_det_timer_check(vm_atpit(vm), vcpu->branch_count_total,
	    vlapic->det_vtsc);
	fired |= vrtc_det_timer_check(vm_rtc(vm), vlapic->det_vtsc);
	fired |= vhpet_det_timer_check(vm_hpet(vm), vcpu->branch_count_total,
	    vlapic->det_vtsc);
	return (fired);
}

/*
 * dhyve: Find the earliest armed timer target across LAPIC, PIT,
 * and RTC.  Returns 0 if no timers are armed.
 */
uint64_t
vmx_det_next_timer_target(struct vmx_vcpu *vcpu, struct vlapic *vlapic)
{
	uint64_t next, t;

	next = 0;

	vmx_det_sync_time_devices(vcpu, vlapic);

	/* LAPIC timer target */
	t = vlapic->det_timer_target;
	if (t != 0 && (next == 0 || t < next))
		next = t;

	/* PIT timer target */
	t = vatpit_det_timer_target(vm_atpit(vcpu->vmx->vm));
	if (t != 0 && (next == 0 || t < next))
		next = t;

	/* RTC timer target */
	t = vrtc_det_timer_target(vm_rtc(vcpu->vmx->vm));
	if (t != 0 && (next == 0 || t < next))
		next = t;

	/* HPET timer target (earliest across all 8 timers) */
	t = vhpet_det_timer_target(vm_hpet(vcpu->vmx->vm));
	if (t != 0 && (next == 0 || t < next))
		next = t;

	return (next);
}

static uint64_t
vmx_det_branch_target_from_vtsc(struct vmx_vcpu *vcpu, uint64_t target_vtsc)
{
	uint64_t current_vtsc;
	uint64_t delta_branches;
	uint64_t delta_vtsc;

	KASSERT(vmx_det_vtsc_active(vcpu), ("deterministic TSC inactive"));

	current_vtsc = vmx_det_timer_vtsc(vcpu);
	if (target_vtsc <= current_vtsc)
		return (vcpu->branch_count_total);

	delta_vtsc = target_vtsc - current_vtsc;
	delta_branches = howmany(delta_vtsc * 1000ULL,
	    vcpu->det_tsc_per_branch_x1000);
	return (vcpu->branch_count_total + delta_branches);
}

/*
 * dhyve: Fast-forward deterministic vTSC to the given timer target
 * and fire all timers at the new time.
 *
 * Returns the old vTSC (before the skip), or 0 if no skip
 * was performed.
 */
uint64_t
vmx_det_fast_forward(struct vmx_vcpu *vcpu, struct vlapic *vlapic,
    uint64_t target_vtsc)
{
	uint64_t old_vtsc;

	if (target_vtsc == 0)
		return (0);
	old_vtsc = vmx_det_advance_vtsc(vcpu, target_vtsc);
	if (old_vtsc == 0)
		return (0);

	/* Update subsystem deterministic time snapshots. */
	vmx_det_sync_time_devices(vcpu, vlapic);

	/*
	 * HLT time-skips advance only vTSC, not branch_count_total. Fire timers at
	 * the new virtual time so vm_handle_hlt() can observe the pending interrupt
	 * and return immediately.
	 */
	vlapic_det_timer_check(vlapic, vcpu->branch_count_total,
	    vlapic->det_vtsc);
	vatpit_det_timer_check(vm_atpit(vcpu->vmx->vm),
	    vcpu->branch_count_total,
	    vlapic->det_vtsc);
	vrtc_det_timer_check(vm_rtc(vcpu->vmx->vm),
	    vlapic->det_vtsc);
	vhpet_det_timer_check(vm_hpet(vcpu->vmx->vm),
	    vcpu->branch_count_total,
	    vlapic->det_vtsc);

	return (old_vtsc);
}

void
vmx_det_timer_fence_refresh(struct vmx_vcpu *vcpu, struct vlapic *vlapic,
    bool vmcs_loaded)
{
	uint64_t prev_timer_vtsc_target;
	uint64_t timer_branch_target;
	uint64_t target;
	enum vmx_det_fence_kind kind;

	if (!vcpu->pmc_enabled)
		return;

	prev_timer_vtsc_target = vcpu->det_timer_fence_vtsc_target;
	vcpu->det_timer_fence_vtsc_target = vmx_det_next_timer_target(vcpu,
	    vlapic);
	if (vcpu->det_timer_fence_vtsc_target != 0 &&
	    vcpu->det_timer_fence_vtsc_target <= vmx_det_timer_vtsc(vcpu)) {
		/*
		 * Timer fences are only deterministic preemption points. If the
		 * earliest timer target is already due, consume it now instead of
		 * repeatedly re-arming an overdue countdown=0 fence that never fires.
		 */
		vmx_det_timer_check_all(vcpu, vlapic);
		vcpu->det_timer_fence_vtsc_target = vmx_det_next_timer_target(vcpu,
		    vlapic);
	}
	if (vcpu->det_timer_fence_vtsc_target != prev_timer_vtsc_target)
		vcpu->det_timer_fence_branch_target = 0;
	if (vcpu->det_timer_fence_vtsc_target == 0)
		vcpu->det_timer_fence_branch_target = 0;
	target = vcpu->det_fence_user_target;
	kind = target != 0 ? VMX_DET_FENCE_USER : VMX_DET_FENCE_NONE;
	timer_branch_target = 0;
	if (vcpu->det_timer_fence_vtsc_target != 0) {
		timer_branch_target = vcpu->det_timer_fence_branch_target;
		if (timer_branch_target < vcpu->branch_count_total ||
		    timer_branch_target == 0) {
			timer_branch_target = vmx_det_branch_target_from_vtsc(vcpu,
			    vcpu->det_timer_fence_vtsc_target);
			vcpu->det_timer_fence_branch_target = timer_branch_target;
		}
	}
	if (timer_branch_target != 0 &&
	    (target == 0 || timer_branch_target < target)) {
		target = timer_branch_target;
		kind = VMX_DET_FENCE_TIMER;
	}
	if (target == 0) {
		if (vcpu->det_fence_nmi_armed) {
			vcpu->pmc_msr_area[1].val = PERFEVTSEL_BR_COND_RETIRED;
			if (x2apic_mode)
				wrmsr(MSR_APIC_LVT_PCINT,
				    vcpu->det_fence_saved_lvtpc);
			vcpu->det_fence_nmi_armed = false;
		}
		if (vcpu->det_fence_stepping) {
			vcpu->det_fence_stepping = false;
			vcpu->cap.proc_ctls &= ~PROCBASED_MTF;
		}
		vcpu->det_fence_kind = VMX_DET_FENCE_NONE;
		vcpu->det_fence_target = 0;
		vmx_det_vmcs_sync_fence(vcpu, vmcs_loaded);
		return;
	}

	if (vcpu->det_fence_target == target &&
	    vcpu->det_fence_kind == kind)
		return;

	if (vmcs_loaded)
		(void)vmx_det_fence_rearm_loaded(vcpu, target, kind);
	else
		(void)vmx_det_fence_rearm(vcpu, target, kind);
}

void
vmx_det_vmcs_sync_fence(struct vmx_vcpu *vcpu, bool vmcs_loaded)
{

	if (!vmcs_loaded)
		VMPTRLD(vcpu->vmcs);
	vmcs_write(VMCS_PRI_PROC_BASED_CTLS, vcpu->cap.proc_ctls);
	vmcs_write(VMCS_ENTRY_MSR_LOAD_COUNT,
	    vcpu->det_fence_nmi_armed ? PMC_MSR_COUNT_MAX : PMC_MSR_COUNT);
	if (!vmcs_loaded)
		VMCLEAR(vcpu->vmcs);
}

/*
 * dhyve: Deterministic branch-count fence ("shoot early, step forward").
 */

/*
 * vmx_det_fence_arm -- arm an exact branch-count fence.
 */
int
vmx_det_fence_arm(struct vcpu *vcpuh, uint64_t target)
{
	struct vmx_vcpu *vcpu;

	vcpu = vcpu_getcookie(vcpuh);
	if (!vcpu->pmc_enabled)
		return (ENXIO);
	vcpu->det_fence_user_target = target;
	vmx_det_timer_fence_refresh(vcpu, vm_lapic(vcpu->vcpu), false);
	return (0);
}

static int
vmx_det_fence_rearm(struct vmx_vcpu *vcpu, uint64_t target,
    enum vmx_det_fence_kind kind)

{

	return (vmx_det_fence_rearm_internal(vcpu, target, kind, false));
}

static int
vmx_det_fence_rearm_loaded(struct vmx_vcpu *vcpu, uint64_t target,
    enum vmx_det_fence_kind kind)

{

	return (vmx_det_fence_rearm_internal(vcpu, target, kind, true));
}

static int
vmx_det_fence_rearm_internal(struct vmx_vcpu *vcpu, uint64_t target,
    enum vmx_det_fence_kind kind, bool vmcs_loaded)
{
	uint64_t branch_target;
	uint64_t remaining;
	uint64_t skid_budget;

	/*
	 * Fence ownership changes must clear any stale MTF state before
	 * selecting the new mode. Otherwise PROCBASED_MTF can remain set
	 * while det_fence_stepping is false, leaking hardware MTF exits to
	 * userspace as VM_EXITCODE_MTRAP.
	 */
	vcpu->cap.proc_ctls &= ~PROCBASED_MTF;
	vcpu->det_fence_target = target;
	vcpu->det_fence_kind = kind;
	vcpu->det_fence_stepping = false;
	vcpu->det_fence_nmi_armed = false;
	atomic_store_int(&vcpu->det_fence_nmi_claimed, 0);
	skid_budget = vmx_det_fence_is_timer_kind(kind) ?
	    DET_TIMER_FENCE_SKID_BUDGET :
	    DET_FENCE_SKID_BUDGET;
	branch_target = target;

	if (branch_target <= vcpu->branch_count_total) {
		/*
		 * If the target is already reached (or overdue), switch straight
		 * into MTF so the next guest instruction resolves the fence at a
		 * deterministic boundary. Timer fences complete internally in the
		 * MTF handler; userspace fences return VM_EXITCODE_DET_FENCE.
		 */
		DHYVE_KLOG_FENCE_ARM(vcpu->vmx->vm, vcpu->vcpuid,
		    vcpu->branch_count_total, target, 0,
		    vcpu->pmc_last_count);
		vcpu->det_fence_stepping = true;
		vcpu->cap.proc_ctls |= PROCBASED_MTF;
		vmx_det_vmcs_sync_fence(vcpu, vmcs_loaded);
		return (0);
	}

	remaining = branch_target - vcpu->branch_count_total;
	if (remaining <= skid_budget) {
		/*
		 * Enter exact stepping only for the final skid window. Timer fences
		 * use a much smaller budget to keep deterministic preemption exact
		 * while limiting the MTF tail.
		 */
		DHYVE_KLOG_FENCE_ARM(vcpu->vmx->vm, vcpu->vcpuid,
		    vcpu->branch_count_total, target, 0,
		    vcpu->pmc_last_count);
		vcpu->det_fence_stepping = true;
		vcpu->cap.proc_ctls |= PROCBASED_MTF;
		vmx_det_vmcs_sync_fence(vcpu, vmcs_loaded);
		return (0);
	}

	/*
	 * Program PMC0 countdown: overflow fires after
	 * (remaining - SKID_BUDGET) more guest branches.
	 *
	 * IA32_PMC0 width is host-dependent.
	 * Use host PMC width arithmetic for the countdown value so
	 * that pmc_last_count (which mirrors what hardware
	 * will actually load) stays consistent.
	 *
	 *   PMC0 = (0 - (remaining - SKID_BUDGET)) & pmc_mask
	 *
	 * After (remaining - SKID_BUDGET) increments PMC0 wraps to 0,
	 * triggering the overflow interrupt.
	 */
	vcpu->pmc_msr_area[0].val =
	    (0ULL - (remaining - skid_budget)) & vcpu->pmc_mask;

	/*
	 * Enable PMI (PMC overflow interrupt) on PERFEVTSEL0 by
	 * setting PERFEVTSEL_INT (bit 20).  This causes PMC0 overflow
	 * to fire a PMI NMI through the host LAPIC LVTPC register.
	 * The VMCS entry MSR load area loads this value on every VM
	 * entry while the fence is armed.
	 */
	vcpu->pmc_msr_area[1].val =
	    PERFEVTSEL_BR_COND_RETIRED | PERFEVTSEL_INT;

	/*
	 * Update pmc_last_count to match the new countdown value.
	 */
	vcpu->pmc_last_count = vcpu->pmc_msr_area[0].val;

	DHYVE_KLOG_FENCE_ARM(vcpu->vmx->vm, vcpu->vcpuid,
	    vcpu->branch_count_total, target,
	    vcpu->pmc_msr_area[0].val, vcpu->pmc_last_count);

	/*
	 * Program host LVTPC (LAPIC LVT Performance Counter) to deliver
	 * PMC overflow as an NMI.
	 */
	KASSERT(x2apic_mode, ("vmx_det_fence_arm: x2APIC mode required"));
	vcpu->det_fence_saved_lvtpc =
	    (uint32_t)rdmsr(MSR_APIC_LVT_PCINT);
	/*
	 * NMI delivery mode = 0x400, unmasked (bit 16 clear).
	 */
	wrmsr(MSR_APIC_LVT_PCINT, APIC_LVT_DM_NMI);

	vcpu->pmc_msr_area[3].index = MSR_IA_GLOBAL_OVF_CTRL;
	vcpu->pmc_msr_area[3].val = 1ULL;	/* clear PMC0 OVF bit */

	vcpu->det_fence_nmi_armed = true;
	vmx_det_vmcs_sync_fence(vcpu, vmcs_loaded);
	return (0);
}

/*
 * vmx_det_fence_disarm -- disarm an armed fence and restore normal state.
 */
void
vmx_det_fence_disarm(struct vcpu *vcpuh)
{
	struct vmx_vcpu *vcpu;

	vcpu = vcpu_getcookie(vcpuh);
	vcpu->det_fence_user_target = 0;
	atomic_store_int(&vcpu->det_fence_nmi_claimed, 0);

	if (vcpu->det_fence_nmi_armed) {
		/* Remove OVF_CTRL entry from VMCS load list. */
		VMPTRLD(vcpu->vmcs);
		vmcs_write(VMCS_ENTRY_MSR_LOAD_COUNT, PMC_MSR_COUNT);
		VMCLEAR(vcpu->vmcs);

		/* Restore PERFEVTSEL0 (clear PERFEVTSEL_INT). */
		vcpu->pmc_msr_area[1].val = PERFEVTSEL_BR_COND_RETIRED;

		/* Restore host LVTPC. */
		if (x2apic_mode)
			wrmsr(MSR_APIC_LVT_PCINT,
			    vcpu->det_fence_saved_lvtpc);

		vcpu->det_fence_nmi_armed = false;
	}

	if (vcpu->det_fence_stepping) {
		vcpu->det_fence_stepping = false;
		vcpu->cap.proc_ctls &= ~PROCBASED_MTF;
		VMPTRLD(vcpu->vmcs);
		vmcs_write(VMCS_PRI_PROC_BASED_CTLS, vcpu->cap.proc_ctls);
		VMCLEAR(vcpu->vmcs);
	}

	vcpu->det_fence_kind = VMX_DET_FENCE_NONE;
	vcpu->det_fence_target = 0;
	vmx_det_timer_fence_refresh(vcpu, vm_lapic(vcpu->vcpu), false);
}

/*
 * vmx_det_fence_nmi_fire -- handle PMC overflow while fence is armed.
 */
void
vmx_det_fence_nmi_fire(struct vmx_vcpu *vcpu)
{
	/*
	 * Rebase PMC0 to free-running from the current count.
	 */

	/* Remove the OVF_CTRL VMCS entry load. */
	vmcs_write(VMCS_ENTRY_MSR_LOAD_COUNT, PMC_MSR_COUNT);

	/*
	 * Clear PERFEVTSEL_INT (disable PMI) and restore LVTPC.
	 */
	vcpu->pmc_msr_area[1].val = PERFEVTSEL_BR_COND_RETIRED;
	if (x2apic_mode)
		wrmsr(MSR_APIC_LVT_PCINT, vcpu->det_fence_saved_lvtpc);

	/* Enable MTF single-stepping for exact fence completion. */
	vcpu->cap.proc_ctls |= PROCBASED_MTF;
	vmcs_write(VMCS_PRI_PROC_BASED_CTLS, vcpu->cap.proc_ctls);

	vcpu->det_fence_nmi_armed = false;
	vcpu->det_fence_stepping = true;
	atomic_store_int(&vcpu->det_fence_nmi_claimed, 0);

	DHYVE_KLOG_FENCE_NMI(vcpu->vmx->vm, vcpu->vcpuid,
	    vcpu->branch_count_total);
}
