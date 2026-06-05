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

#ifndef _DHYVE_KLOG_H_
#define _DHYVE_KLOG_H_

#ifdef _KERNEL
#include <sys/types.h>
#include <sys/param.h>
#include <machine/atomic.h>
#else
#include <sys/types.h>
#include <stdint.h>
#include <stdbool.h>
#endif

struct dhyve_klog_entry {
	uint64_t	branch_count;	/* branch count (det timestamp) */
	uint32_t	event;		/* DKLOG_* event type */
	uint16_t	vcpuid;		/* vCPU that generated this */
	uint16_t	_pad;		/* padding for alignment */
	uint64_t	data[4];	/* event-specific data */
};

/*
 * Compile-time size check.
 */
#ifdef _KERNEL
_Static_assert(sizeof(struct dhyve_klog_entry) == 48, "klog entry size");
#endif

/*
 * Event types.
 */
#define	DKLOG_TIMER_FIRE	0x0001	/* LAPIC timer fired */
#define	DKLOG_TIMER_ARM		0x0002	/* LAPIC timer armed */
#define	DKLOG_TIMER_NEXT	0x0003	/* LAPIC periodic next target */
#define	DKLOG_TIMER_MODE	0x0004	/* LAPIC timer mode change */
#define	DKLOG_PMC_READ		0x0010	/* PMC counter read */
#define	DKLOG_PMC_WRITE		0x0011	/* PMC counter write/reset */
#define	DKLOG_PMC_DELTA		0x0012	/* PMC delta after VM exit */
#define	DKLOG_VMEXIT		0x0020	/* VM exit */
#define	DKLOG_VMENTRY		0x0021	/* VM entry */
#define	DKLOG_INTR_INJECT	0x0030	/* Interrupt injected */
#define	DKLOG_INTR_WINDOW	0x0031	/* Interrupt window exit */
#define	DKLOG_LAPIC_ICR		0x0040	/* LAPIC ICR write */
#define	DKLOG_LAPIC_REG_R	0x0041	/* LAPIC register read */
#define	DKLOG_LAPIC_REG_W	0x0042	/* LAPIC register write */
#define	DKLOG_IOAPIC_PIN	0x0050	/* IOAPIC pin assert/deassert */
#define	DKLOG_MSR_READ		0x0060	/* MSR read */
#define	DKLOG_MSR_WRITE		0x0061	/* MSR write */
#define	DKLOG_NMI_INJECT	0x0032	/* NMI injected */
#define	DKLOG_EXTINT_INJECT	0x0033	/* External interrupt injected */
#define	DKLOG_EXCEPTION_INJECT	0x0034	/* Exception injected */
#define	DKLOG_LAPIC_EOI		0x0043	/* LAPIC EOI processed */
#define	DKLOG_LAPIC_INTR_SET	0x0044	/* Interrupt posted to IRR */
#define	DKLOG_LAPIC_INTR_ACCEPT	0x0045	/* Interrupt accepted (IRR->ISR) */
#define	DKLOG_LAPIC_FIRE_LVT	0x0046	/* LVT entry fired */
#define	DKLOG_IOAPIC_EOI	0x0051	/* IOAPIC EOI processed */
#define	DKLOG_IOAPIC_REDIR_W	0x0052	/* IOAPIC redirection table write */
#define	DKLOG_REP_INTR		0x0070	/* REP instruction interrupted */
#define	DKLOG_HLT		0x0080	/* HLT instruction */
#define	DKLOG_HLT_SKIP		0x0081	/* HLT time skip */
#define	DKLOG_FENCE_TIMER	0x0082	/* Fence-time timer/device state */
#define	DKLOG_EPT_FAULT		0x0090	/* EPT violation */
#define	DKLOG_PIT_FIRE		0x00A0	/* PIT timer fired */
#define	DKLOG_PIT_ARM		0x00A1	/* PIT timer armed */
#define	DKLOG_PIC_IRQ		0x00B0	/* PIC pin state change */
#define	DKLOG_PIC_NOTIFY	0x00B1	/* PIC notify to LAPIC */
#define	DKLOG_PIC_EOI		0x00B2	/* PIC interrupt accepted */
#define	DKLOG_HPET_FIRE		0x00C0	/* HPET timer fired */
#define	DKLOG_HPET_ARM		0x00C1	/* HPET timer armed */
#define	DKLOG_HPET_REG_W	0x00C2	/* HPET register write */
#define	DKLOG_HPET_REG_R	0x00C3	/* HPET register read */
#define	DKLOG_RTC_INTR		0x00D0	/* RTC interrupt fired */
#define	DKLOG_RTC_REG_W		0x00D1	/* RTC register write */
#define	DKLOG_RTC_REG_R		0x00D2	/* RTC register read */
#define	DKLOG_HEARTBEAT		0x00E0	/* Host wall-clock heartbeat */
#define	DKLOG_FENCE_ARM		0x00E1	/* Branch fence armed (target count) */
#define	DKLOG_FENCE_NMI		0x00E2	/* PMC overflow NMI fired */
#define	DKLOG_FENCE_FIRE	0x00E3	/* Exact branch target reached */
#define	DKLOG_VMX_CTLS		0x00EE	/* VMX control snapshot */
#define	DKLOG_EXTINT_FAST	0x00EF	/* extint in inflate_fast copy window */
#define	DKLOG_UART_TX		0x00F0	/* UART TX line from guest */
#define	DKLOG_RDTSC_EMU		0x00F1	/* In-kernel RDTSC handled */
#define	DKLOG_RUN_CHUNK		0x00F2	/* vmx_run handled chunk */
#define	DKLOG_EXIT_SEQ		0x00F3	/* recent raw exit reasons */
#define	DKLOG_RDTSC_USER	0x00F6	/* userspace RDTSC boundary state */
#define	DKLOG_CPUID		0x00F7	/* CPUID inputs/results */
#define	DKLOG_DELAY_TSC_START	0x00F8	/* delay_tsc loop entry */
#define	DKLOG_DELAY_TSC_SUMMARY	0x00F9	/* delay_tsc loop summary */
#define	DKLOG_GPA_TRACE		0x00FA	/* targeted GPA write trace */
#define	DKLOG_RUN_PMC		0x00FC	/* vmx_run PMC/accounting state */
#define	DKLOG_IO80		0x00FD	/* handled port 0x80 I/O */
#define	DKLOG_IO80_CTX		0x00FE	/* breadcrumb argument context */
#define	DKLOG_IO80_REGS		0x00FF	/* breadcrumb extra registers */
#define	DKLOG_EVENT_MAX		0x00FF	/* max event for format table */

/*
 * DKLOG_UART_TX payload layout:
 *
 * A single klog entry carries one line of guest UART output.
 * The line is NUL-terminated and packed into the data[] fields.
 *
 *   data[0]:  length (number of bytes in data[1..3])
 *   data[1]:  bytes  0.. 7 (packed little-endian)
 *   data[2]:  bytes  8..15 (packed little-endian)
 *   data[3]:  bytes 16..23 (packed little-endian)
 *
 * Maximum line length per entry: 24 characters.
 * Longer lines are split across multiple entries.
 * The NUL terminator is NOT counted in data[0].
 */
#define	DKLOG_UART_TX_MAX_CHARS	24

/*
 * Default buffer size: 128 MB / 48 bytes = 2,796,202 entries.
 * Configurable via sysctl hw.vmm.klog_entries.
 */
#define	DHYVE_KLOG_DEFAULT_ENTRIES	((128 * 1024 * 1024) / \
					    sizeof(struct dhyve_klog_entry))

/*
 * High-watermark: 75% of buffer capacity.
 */
#define	DHYVE_KLOG_WATERMARK_PCT	75

/*
 * Klog control commands (for VM_KLOG_CTL ioctl).
 */
#define	DHYVE_KLOG_CTL_ENABLE		1
#define	DHYVE_KLOG_CTL_DISABLE		2
#define	DHYVE_KLOG_CTL_QUERY		3

#ifdef _KERNEL

struct dhyve_klog {
	struct dhyve_klog_entry	*buf;		/* ring buffer */
	uint32_t		size;		/* number of entries */
	volatile uint32_t	windex;		/* write index (atomic) */
	uint32_t		rindex;		/* read index */
	volatile uint32_t	overflow;	/* overflow counter */
	bool			enabled;	/* logging enabled */
	bool			watermark_hit;	/* high-watermark flag */
};

struct dhyve_klog	*dhyve_klog_create(uint32_t num_entries);
void			 dhyve_klog_destroy(struct dhyve_klog *klog);

int	dhyve_klog_read(struct dhyve_klog *klog,
	    struct dhyve_klog_entry *out, uint32_t max_entries,
	    uint32_t *overflow_out);

uint32_t	dhyve_klog_available(struct dhyve_klog *klog);
bool		dhyve_klog_watermark(struct dhyve_klog *klog);

static __inline void
dhyve_klog_write(struct dhyve_klog *klog, uint32_t event, uint16_t vcpuid,
    uint64_t branch_count, uint64_t d0, uint64_t d1, uint64_t d2, uint64_t d3)
{
	struct dhyve_klog_entry *ent;
	uint32_t idx, avail;

	if (klog == NULL || !klog->enabled)
		return;

	/*
	 * Claim a slot with an atomic increment.  Single-writer in
	 * practice (one vCPU per VM), but atomic is correct and cheap.
	 */
	idx = atomic_fetchadd_32(&klog->windex, 1);

	/*
	 * Check for overflow: if we've lapped the reader, record it.
	 */
	avail = idx - klog->rindex;
	if (avail >= klog->size) {
		atomic_add_32(&klog->overflow, 1);
		return;
	}

	ent = &klog->buf[idx % klog->size];
	ent->branch_count = branch_count;
	ent->event = event;
	ent->vcpuid = vcpuid;
	ent->_pad = 0;
	ent->data[0] = d0;
	ent->data[1] = d1;
	ent->data[2] = d2;
	ent->data[3] = d3;

	/*
	 * Check high-watermark (75% full).
	 */
	if (!klog->watermark_hit &&
	    avail >= (klog->size * DHYVE_KLOG_WATERMARK_PCT / 100)) {
		klog->watermark_hit = true;
	}
}

/*
 * Convenience macros for common events.
 */
struct vm;
struct dhyve_klog *vm_get_klog(struct vm *vm);

#define	DHYVE_KLOG(vm, event, vcpuid, branch_count, d0, d1, d2, d3)	\
	dhyve_klog_write(vm_get_klog(vm), (event), (vcpuid),		\
	    (branch_count), (d0), (d1), (d2), (d3))

/* LAPIC timer events */
/* data[0]=vtsc, data[1]=target, data[2]=period */
#define	DHYVE_KLOG_TIMER_FIRE(vm, vcpuid, branch_count, vtsc, target, period) \
	DHYVE_KLOG(vm, DKLOG_TIMER_FIRE, vcpuid, branch_count,		\
	    vtsc, target, period, 0)

#define	DHYVE_KLOG_TIMER_ARM(vm, vcpuid, branch_count, icr, period, target) \
	DHYVE_KLOG(vm, DKLOG_TIMER_ARM, vcpuid, branch_count,		\
	    icr, period, target, 0)

/* data[0]=vtsc, data[1]=target */
#define	DHYVE_KLOG_TIMER_NEXT(vm, vcpuid, branch_count, vtsc, target)	\
	DHYVE_KLOG(vm, DKLOG_TIMER_NEXT, vcpuid, branch_count,		\
	    vtsc, target, 0, 0)

/* PMC events */
/* data[0]=delta, data[1]=rip, data[2]=count, data[3]=pmc_last_count */
#define	DHYVE_KLOG_PMC_DELTA(vm, vcpuid, branch_count, delta, rip,	\
    count, last)							\
	DHYVE_KLOG(vm, DKLOG_PMC_DELTA, vcpuid, branch_count,		\
	    delta, rip, count, last)

/* VM exit/entry */
#define	DHYVE_KLOG_VMEXIT(vm, vcpuid, branch_count, reason, rip)	\
	DHYVE_KLOG(vm, DKLOG_VMEXIT, vcpuid, branch_count,		\
	    reason, rip, 0, 0)

#define	DHYVE_KLOG_VMENTRY(vm, vcpuid, branch_count, rip)		\
	DHYVE_KLOG(vm, DKLOG_VMENTRY, vcpuid, branch_count,		\
	    rip, 0, 0, 0)

/* Interrupt injection */
#define	DHYVE_KLOG_INTR_INJECT(vm, vcpuid, branch_count, vector, type)	\
	DHYVE_KLOG(vm, DKLOG_INTR_INJECT, vcpuid, branch_count,	\
	    vector, type, 0, 0)

#define	DHYVE_KLOG_INTR_WINDOW(vm, vcpuid, branch_count)		\
	DHYVE_KLOG(vm, DKLOG_INTR_WINDOW, vcpuid, branch_count,	\
	    0, 0, 0, 0)

#define	DHYVE_KLOG_NMI_INJECT(vm, vcpuid, branch_count)		\
	DHYVE_KLOG(vm, DKLOG_NMI_INJECT, vcpuid, branch_count,		\
	    0, 0, 0, 0)

#define	DHYVE_KLOG_EXTINT_INJECT(vm, vcpuid, branch_count)		\
	DHYVE_KLOG(vm, DKLOG_EXTINT_INJECT, vcpuid, branch_count,	\
	    0, 0, 0, 0)

#define	DHYVE_KLOG_EXCEPTION_INJECT(vm, vcpuid, branch_count, vector, errcode) \
	DHYVE_KLOG(vm, DKLOG_EXCEPTION_INJECT, vcpuid, branch_count,	\
	    vector, errcode, 0, 0)

/* REP instruction interrupted */
#define	DHYVE_KLOG_REP_INTR(vm, vcpuid, branch_count, rip, rcx)	\
	DHYVE_KLOG(vm, DKLOG_REP_INTR, vcpuid, branch_count,		\
	    rip, rcx, 0, 0)

/* MSR access */
#define	DHYVE_KLOG_MSR_READ(vm, vcpuid, branch_count, msr, val)	\
	DHYVE_KLOG(vm, DKLOG_MSR_READ, vcpuid, branch_count,		\
	    msr, val, 0, 0)

#define	DHYVE_KLOG_MSR_WRITE(vm, vcpuid, branch_count, msr, val)	\
	DHYVE_KLOG(vm, DKLOG_MSR_WRITE, vcpuid, branch_count,		\
	    msr, val, 0, 0)

/* HLT */
#define	DHYVE_KLOG_HLT(vm, vcpuid, branch_count)			\
	DHYVE_KLOG(vm, DKLOG_HLT, vcpuid, branch_count, 0, 0, 0, 0)

/* HLT time skip: old_vtsc -> new_vtsc, next_target */
#define	DHYVE_KLOG_HLT_SKIP(vm, vcpuid, branch_count, old_vtsc, target) \
	DHYVE_KLOG(vm, DKLOG_HLT_SKIP, vcpuid, branch_count,		\
	    old_vtsc, target, 0, 0)

/* EPT fault */
#define	DHYVE_KLOG_EPT_FAULT(vm, vcpuid, branch_count, gpa)		\
	DHYVE_KLOG(vm, DKLOG_EPT_FAULT, vcpuid, branch_count,		\
	    gpa, 0, 0, 0)

/* LAPIC extended events */
#define	DHYVE_KLOG_LAPIC_EOI(vm, vcpuid, branch_count, vector)		\
	DHYVE_KLOG(vm, DKLOG_LAPIC_EOI, vcpuid, branch_count,		\
	    vector, 0, 0, 0)

#define	DHYVE_KLOG_LAPIC_INTR_SET(vm, vcpuid, branch_count, vector, level) \
	DHYVE_KLOG(vm, DKLOG_LAPIC_INTR_SET, vcpuid, branch_count,	\
	    vector, level, 0, 0)

#define	DHYVE_KLOG_LAPIC_INTR_ACCEPT(vm, vcpuid, branch_count, vector)	\
	DHYVE_KLOG(vm, DKLOG_LAPIC_INTR_ACCEPT, vcpuid, branch_count,	\
	    vector, 0, 0, 0)

#define	DHYVE_KLOG_LAPIC_FIRE_LVT(vm, vcpuid, branch_count, vector, mode) \
	DHYVE_KLOG(vm, DKLOG_LAPIC_FIRE_LVT, vcpuid, branch_count,	\
	    vector, mode, 0, 0)

#define	DHYVE_KLOG_LAPIC_ICR(vm, vcpuid, branch_count, icr, dest)	\
	DHYVE_KLOG(vm, DKLOG_LAPIC_ICR, vcpuid, branch_count,		\
	    icr, dest, 0, 0)

#define	DHYVE_KLOG_LAPIC_REG_R(vm, vcpuid, branch_count, offset, val)	\
	DHYVE_KLOG(vm, DKLOG_LAPIC_REG_R, vcpuid, branch_count,	\
	    offset, val, 0, 0)

#define	DHYVE_KLOG_LAPIC_REG_W(vm, vcpuid, branch_count, offset, val)	\
	DHYVE_KLOG(vm, DKLOG_LAPIC_REG_W, vcpuid, branch_count,	\
	    offset, val, 0, 0)

/* IOAPIC events */
#define	DHYVE_KLOG_IOAPIC_PIN(vm, vcpuid, branch_count, pin, state)	\
	DHYVE_KLOG(vm, DKLOG_IOAPIC_PIN, vcpuid, branch_count,		\
	    pin, state, 0, 0)

#define	DHYVE_KLOG_IOAPIC_EOI(vm, vcpuid, branch_count, pin, vector)	\
	DHYVE_KLOG(vm, DKLOG_IOAPIC_EOI, vcpuid, branch_count,		\
	    pin, vector, 0, 0)

#define	DHYVE_KLOG_IOAPIC_REDIR_W(vm, vcpuid, branch_count, pin, lo, hi) \
	DHYVE_KLOG(vm, DKLOG_IOAPIC_REDIR_W, vcpuid, branch_count,	\
	    pin, lo, hi, 0)

/* PIT events */
/* data[0]=vtsc, data[1]=target, data[2]=mode */
#define	DHYVE_KLOG_PIT_FIRE(vm, vcpuid, branch_count, vtsc, target, mode) \
	DHYVE_KLOG(vm, DKLOG_PIT_FIRE, vcpuid, branch_count,		\
	    vtsc, target, mode, 0)

#define	DHYVE_KLOG_PIT_ARM(vm, vcpuid, branch_count, initial, mode)	\
	DHYVE_KLOG(vm, DKLOG_PIT_ARM, vcpuid, branch_count,		\
	    initial, mode, 0, 0)

/* PIC events */
#define	DHYVE_KLOG_PIC_IRQ(vm, vcpuid, branch_count, irq, state)	\
	DHYVE_KLOG(vm, DKLOG_PIC_IRQ, vcpuid, branch_count,		\
	    irq, state, 0, 0)

#define	DHYVE_KLOG_PIC_NOTIFY(vm, vcpuid, branch_count, irq, vector)	\
	DHYVE_KLOG(vm, DKLOG_PIC_NOTIFY, vcpuid, branch_count,		\
	    irq, vector, 0, 0)

#define	DHYVE_KLOG_PIC_EOI(vm, vcpuid, branch_count, vector)		\
	DHYVE_KLOG(vm, DKLOG_PIC_EOI, vcpuid, branch_count,		\
	    vector, 0, 0, 0)

/* HPET events */
/* data[0]=vtsc, data[1]=idx, data[2]=counter */
#define	DHYVE_KLOG_HPET_FIRE(vm, vcpuid, branch_count, vtsc, idx, counter) \
	DHYVE_KLOG(vm, DKLOG_HPET_FIRE, vcpuid, branch_count,		\
	    vtsc, idx, counter, 0)

#define	DHYVE_KLOG_HPET_ARM(vm, vcpuid, branch_count, idx, comparator)	\
	DHYVE_KLOG(vm, DKLOG_HPET_ARM, vcpuid, branch_count,		\
	    idx, comparator, 0, 0)

#define	DHYVE_KLOG_HPET_REG_W(vm, vcpuid, branch_count, offset, val)	\
	DHYVE_KLOG(vm, DKLOG_HPET_REG_W, vcpuid, branch_count,	\
	    offset, val, 0, 0)

#define	DHYVE_KLOG_HPET_REG_R(vm, vcpuid, branch_count, offset, val)	\
	DHYVE_KLOG(vm, DKLOG_HPET_REG_R, vcpuid, branch_count,	\
	    offset, val, 0, 0)

/* RTC events */
#define	DHYVE_KLOG_RTC_INTR(vm, vcpuid, branch_count, reg_c, type)	\
	DHYVE_KLOG(vm, DKLOG_RTC_INTR, vcpuid, branch_count,		\
	    reg_c, type, 0, 0)

#define	DHYVE_KLOG_RTC_REG_W(vm, vcpuid, branch_count, addr, val)	\
	DHYVE_KLOG(vm, DKLOG_RTC_REG_W, vcpuid, branch_count,		\
	    addr, val, 0, 0)

#define	DHYVE_KLOG_RTC_REG_R(vm, vcpuid, branch_count, addr, val)	\
	DHYVE_KLOG(vm, DKLOG_RTC_REG_R, vcpuid, branch_count,		\
	    addr, val, 0, 0)

/* Branch-count fence events */
/* data[0]=target, data[1]=countdown, data[2]=pmc_last_count_set */
#define	DHYVE_KLOG_FENCE_ARM(vm, vcpuid, branch_count, target,		\
    countdown, pmc_last)						\
	DHYVE_KLOG(vm, DKLOG_FENCE_ARM, vcpuid, branch_count,		\
	    target, countdown, pmc_last, 0)

#define	DHYVE_KLOG_FENCE_NMI(vm, vcpuid, branch_count)			\
	DHYVE_KLOG(vm, DKLOG_FENCE_NMI, vcpuid, branch_count,		\
	    0, 0, 0, 0)

#define	DHYVE_KLOG_FENCE_FIRE(vm, vcpuid, branch_count)		\
	DHYVE_KLOG(vm, DKLOG_FENCE_FIRE, vcpuid, branch_count,		\
	    0, 0, 0, 0)

/* Fence-time timer/device summary */
/* data[0]=tag, data[1]=a, data[2]=b, data[3]=c */
#define	DHYVE_KLOG_FENCE_TIMER(vm, vcpuid, branch_count, tag, a, b, c) \
	DHYVE_KLOG(vm, DKLOG_FENCE_TIMER, vcpuid, branch_count,		\
	    tag, a, b, c)

/* In-kernel RDTSC/RDTSCP emulation */
/* data[0]=vtsc, data[1]=rip, data[2]=delta_from_prev, data[3]=flags */
#define	DHYVE_KLOG_RDTSC_EMU(vm, vcpuid, branch_count, vtsc, rip,	\
	    delta_from_prev, flags)					\
	DHYVE_KLOG(vm, DKLOG_RDTSC_EMU, vcpuid, branch_count,		\
	    vtsc, rip, delta_from_prev, flags)

/* vmx_run handled-loop chunking */
/* data[0]=segment_delta, data[1]=entry_rip, data[2]=exit_rip, data[3]=meta */
/* meta[15:0]=exit_reason, bit16=handled, bit17=handled_rdtsc, */
/* bit18=handled_inout, bit19=handled_extint, bits47:32=vmexit->exitcode, */
/* bit48=handled_after_exit_process */
#define	DHYVE_KLOG_RUN_CHUNK(vm, vcpuid, branch_count, segment_delta,	\
	    entry_rip, exit_rip, meta)					\
	DHYVE_KLOG(vm, DKLOG_RUN_CHUNK, vcpuid, branch_count,		\
	    segment_delta, entry_rip, exit_rip, meta)

/* recent raw exit reasons prior to a surfaced RDTSC */
/* data[0..3]=four most recent raw exit reasons, oldest->newest */
#define	DHYVE_KLOG_EXIT_SEQ(vm, vcpuid, branch_count, r0, r1, r2, r3) \
	DHYVE_KLOG(vm, DKLOG_EXIT_SEQ, vcpuid, branch_count, r0, r1, r2, r3)

/* surfaced userspace RDTSC boundary state */
/* data[0]=prev_userspace_branch, data[1]=delta_from_userspace, */
/* data[2]=flags, data[3]=rip */
#define	DHYVE_KLOG_RDTSC_USER(vm, vcpuid, branch_count, prev_branch,	\
	    delta_userspace, flags, rip)				\
	DHYVE_KLOG(vm, DKLOG_RDTSC_USER, vcpuid, branch_count,		\
	    prev_branch, delta_userspace, flags, rip)

/* handled CPUID state */
/* data[0]=in_eax, data[1]=in_ecx, data[2]=out_eax, data[3]=out_ecx */
#define	DHYVE_KLOG_CPUID(vm, vcpuid, branch_count, in_eax, in_ecx,	\
	    out_eax, out_ecx)					\
	DHYVE_KLOG(vm, DKLOG_CPUID, vcpuid, branch_count,		\
	    in_eax, in_ecx, out_eax, out_ecx)

/* delay_tsc loop entry */
/* data[0]=cycles, data[1]=rip, data[2]=vtsc, data[3]=0 */
#define	DHYVE_KLOG_DELAY_TSC_START(vm, vcpuid, branch_count, cycles, rip,	\
	    vtsc)						\
	DHYVE_KLOG(vm, DKLOG_DELAY_TSC_START, vcpuid, branch_count,	\
	    cycles, rip, vtsc, 0)

/* delay_tsc loop summary */
/* data[0]=start_branch, data[1]=end_branch, data[2]=pause_count, */
/* data[3]=rdtsc_count */
#define	DHYVE_KLOG_DELAY_TSC_SUMMARY(vm, vcpuid, branch_count,		\
	    start_branch, end_branch, pause_count, rdtsc_count)		\
	DHYVE_KLOG(vm, DKLOG_DELAY_TSC_SUMMARY, vcpuid, branch_count,	\
	    start_branch, end_branch, pause_count, rdtsc_count)

/* targeted GPA trace */
/* data[0]=gpa, data[1]=rip, data[2]=fault_type, data[3]=qual */
#define	DHYVE_KLOG_GPA_TRACE(vm, vcpuid, branch_count, gpa, rip,	\
	    fault_type, qual)					\
	DHYVE_KLOG(vm, DKLOG_GPA_TRACE, vcpuid, branch_count,		\
	    gpa, rip, fault_type, qual)

/* vmx_run PMC/accounting state */
/* data[0]=pmc_prev, data[1]=pmc_count, data[2]=post_exit_rip, data[3]=meta */
/* meta[15:0]=raw_exit_reason, bits31:16=vmexit->exitcode, */
/* bits47:32=handled_loop_iter, bit48=handled_after_exit_process, */
/* bit49=post_exit_rip_changed */
#define	DHYVE_KLOG_RUN_PMC(vm, vcpuid, branch_count, pmc_prev, pmc_count, \
	    post_exit_rip, meta) \
	DHYVE_KLOG(vm, DKLOG_RUN_PMC, vcpuid, branch_count,		\
	    pmc_prev, pmc_count, post_exit_rip, meta)

/* handled port 0x80 I/O */
/* data[0]=value, data[1]=rip, data[2]=meta, data[3]=0 */
/* meta[0]=in, meta[7:4]=bytes */
#define	DHYVE_KLOG_IO80(vm, vcpuid, branch_count, value, rip, meta) \
	DHYVE_KLOG(vm, DKLOG_IO80, vcpuid, branch_count,		\
	    value, rip, meta, 0)

/* targeted port 0x80 breadcrumb arguments */
/* data[0]=vmexit->branch_count, data[1]=rdi, data[2]=rsi, data[3]=rdx */
#define	DHYVE_KLOG_IO80_CTX(vm, vcpuid, branch_count, exit_branches, rdi, \
	    rsi, rdx) \
	DHYVE_KLOG(vm, DKLOG_IO80_CTX, vcpuid, branch_count,		\
	    exit_branches, rdi, rsi, rdx)

/* targeted port 0x80 breadcrumb extra registers */
/* data[0]=rax, data[1]=rcx, data[2]=rsp, data[3]=0 */
#define	DHYVE_KLOG_IO80_REGS(vm, vcpuid, branch_count, rax, rcx, rsp) \
	DHYVE_KLOG(vm, DKLOG_IO80_REGS, vcpuid, branch_count,		\
	    rax, rcx, rsp, 0)

/* extint in inflate_fast copy window */
/* data[0]=tag, data[1]=a, data[2]=b, data[3]=c */
#define	DHYVE_KLOG_EXTINT_FAST(vm, vcpuid, branch_count, tag, a, b, c) \
	DHYVE_KLOG(vm, DKLOG_EXTINT_FAST, vcpuid, branch_count,		\
	    tag, a, b, c)

/* vmx control snapshot */
/* data[0]=tag, data[1]=pinbased, data[2]=procbased2, data[3]=exitctls */
#define	DHYVE_KLOG_VMX_CTLS(vm, vcpuid, branch_count, tag, pin, proc2, exit) \
	DHYVE_KLOG(vm, DKLOG_VMX_CTLS, vcpuid, branch_count,		\
	    tag, pin, proc2, exit)


#endif /* _KERNEL */

#endif /* _DHYVE_KLOG_H_ */
