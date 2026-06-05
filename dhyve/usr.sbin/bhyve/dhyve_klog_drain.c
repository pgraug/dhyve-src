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
#include <machine/vmm_dev.h>

#include <assert.h>
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <vmmapi.h>

#include "dhyve_klog_drain.h"
#include "dhyve_log.h"

#include <amd64/vmm/dhyve_klog.h>

#define	KLOG_DRAIN_BATCH	4096

static struct vmctx	*drain_ctx;
static struct dhyve_klog_entry *drain_batch;
static bool		 drain_started;

static bool		 in_fence_nmi_window;

static bool
klog_prefix_uses_vtsc(uint32_t event)
{

	switch (event) {
	case DKLOG_TIMER_FIRE:
	case DKLOG_TIMER_NEXT:
	case DKLOG_PIT_FIRE:
	case DKLOG_HPET_FIRE:
		return (true);
	default:
		return (false);
	}
}

static uint64_t
klog_prefix_value(const struct dhyve_klog_entry *ent)
{

	switch (ent->event) {
	case DKLOG_TIMER_FIRE:
	case DKLOG_TIMER_NEXT:
	case DKLOG_PIT_FIRE:
	case DKLOG_HPET_FIRE:
		return (ent->data[0]);
	default:
		return (ent->branch_count);
	}
}

/*
 * Intel VMX EXIT_REASON_* name table.
 * Must match defines in sys/amd64/vmm/intel/vmcs.h.
 */
static const char *
vmx_exit_reason_name(unsigned reason)
{
	static const char *names[] = {
		[0]  = "EXCEPTION",
		[1]  = "EXT_INTR",
		[2]  = "TRIPLE_FAULT",
		[3]  = "INIT",
		[4]  = "SIPI",
		[5]  = "IO_SMI",
		[6]  = "SMI",
		[7]  = "INTR_WINDOW",
		[8]  = "NMI_WINDOW",
		[9]  = "TASK_SWITCH",
		[10] = "CPUID",
		[11] = "GETSEC",
		[12] = "HLT",
		[13] = "INVD",
		[14] = "INVLPG",
		[15] = "RDPMC",
		[16] = "RDTSC",
		[17] = "RSM",
		[18] = "VMCALL",
		[19] = "VMCLEAR",
		[20] = "VMLAUNCH",
		[21] = "VMPTRLD",
		[22] = "VMPTRST",
		[23] = "VMREAD",
		[24] = "VMRESUME",
		[25] = "VMWRITE",
		[26] = "VMXOFF",
		[27] = "VMXON",
		[28] = "CR_ACCESS",
		[29] = "DR_ACCESS",
		[30] = "INOUT",
		[31] = "RDMSR",
		[32] = "WRMSR",
		[33] = "INVAL_VMCS",
		[34] = "INVAL_MSR",
		[36] = "MWAIT",
		[37] = "MTF",
		[39] = "MONITOR",
		[40] = "PAUSE",
		[41] = "MCE_DURING_ENTRY",
		[43] = "TPR",
		[44] = "APIC_ACCESS",
		[45] = "VIRTUALIZED_EOI",
		[46] = "GDTR_IDTR",
		[47] = "LDTR_TR",
		[48] = "EPT_FAULT",
		[49] = "EPT_MISCONFIG",
		[50] = "INVEPT",
		[51] = "RDTSCP",
		[52] = "VMX_PREEMPT",
		[53] = "INVVPID",
		[54] = "WBINVD",
		[55] = "XSETBV",
		[56] = "APIC_WRITE",
		[57] = "RDRAND",
		[58] = "INVPCID",
		[59] = "VMFUNC",
		[60] = "ENCLS",
		[61] = "RDSEED",
		[62] = "PM_LOG_FULL",
		[63] = "XSAVES",
		[64] = "XRSTORS",
	};
	if (reason < sizeof(names) / sizeof(names[0]) &&
	    names[reason] != NULL)
		return (names[reason]);
	return ("?");
}

/*
 * Event type to format string mapping.
 */
struct klog_fmt {
	uint32_t	event;
	const char	*name;
	const char	*fmt;	/* printf format for data[0..3] */
};

static const struct klog_fmt klog_formats[] = {
	{ DKLOG_TIMER_FIRE,	"TIMER_FIRE",
	    "target=%lu period=%lu" },
	{ DKLOG_TIMER_ARM,	"TIMER_ARM",
	    "icr=%lu period=%lu target=%lu" },
	{ DKLOG_TIMER_NEXT,	"TIMER_NEXT",
	    "target=%lu" },
	{ DKLOG_TIMER_MODE,	"TIMER_MODE",
	    "mode=%lu" },
	{ DKLOG_PMC_READ,	"PMC_READ",
	    "val=%lu" },
	{ DKLOG_PMC_WRITE,	"PMC_WRITE",
	    "val=%lu" },
	{ DKLOG_PMC_DELTA,	"PMC_DELTA",
	    "delta=%lu rip=%#lx count=%#lx last=%#lx" },
	{ DKLOG_VMEXIT,		"VMEXIT",
	    "reason=%lu rip=%#lx" },
	{ DKLOG_VMENTRY,	"VMENTRY",
	    "rip=%#lx" },
	{ DKLOG_INTR_INJECT,	"INTR_INJECT",
	    "vector=%lu type=%lu" },
	{ DKLOG_INTR_WINDOW,	"INTR_WINDOW",
	    "" },
	{ DKLOG_NMI_INJECT,	"NMI_INJECT",
	    "" },
	{ DKLOG_EXTINT_INJECT,	"EXTINT_INJECT",
	    "" },
	{ DKLOG_EXCEPTION_INJECT, "EXCEPTION_INJECT",
	    "vector=%lu errcode=%lu" },
	{ DKLOG_LAPIC_ICR,	"LAPIC_ICR",
	    "val=%#lx" },
	{ DKLOG_LAPIC_REG_R,	"LAPIC_REG_R",
	    "reg=%#lx val=%#lx" },
	{ DKLOG_LAPIC_REG_W,	"LAPIC_REG_W",
	    "reg=%#lx val=%#lx" },
	{ DKLOG_LAPIC_EOI,	"LAPIC_EOI",
	    "vector=%lu" },
	{ DKLOG_LAPIC_INTR_SET,	"LAPIC_INTR_SET",
	    "vector=%lu level=%lu" },
	{ DKLOG_LAPIC_INTR_ACCEPT, "LAPIC_INTR_ACCEPT",
	    "vector=%lu" },
	{ DKLOG_LAPIC_FIRE_LVT, "LAPIC_FIRE_LVT",
	    "vector=%lu mode=%lu" },
	{ DKLOG_IOAPIC_PIN,	"IOAPIC_PIN",
	    "pin=%lu assert=%lu" },
	{ DKLOG_IOAPIC_EOI,	"IOAPIC_EOI",
	    "pin=%lu vector=%lu" },
	{ DKLOG_IOAPIC_REDIR_W, "IOAPIC_REDIR_W",
	    "pin=%lu lo=%#lx hi=%#lx" },
	{ DKLOG_MSR_READ,	"MSR_READ",
	    "msr=%#lx val=%#lx" },
	{ DKLOG_MSR_WRITE,	"MSR_WRITE",
	    "msr=%#lx val=%#lx" },
	{ DKLOG_REP_INTR,	"REP_INTR",
	    "rip=%#lx rcx=%lu" },
	{ DKLOG_HLT,		"HLT",
	    "" },
	{ DKLOG_HLT_SKIP,	"HLT_SKIP",
	    "from_vtsc=%lu target_vtsc=%lu" },
	{ DKLOG_EPT_FAULT,	"EPT_FAULT",
	    "gpa=%#lx" },
	{ DKLOG_PIT_FIRE,	"PIT_FIRE",
	    "target=%lu mode=%lu" },
	{ DKLOG_PIT_ARM,	"PIT_ARM",
	    "initial=%lu mode=%lu" },
	{ DKLOG_PIC_IRQ,	"PIC_IRQ",
	    "irq=%lu state=%lu" },
	{ DKLOG_PIC_NOTIFY,	"PIC_NOTIFY",
	    "irq=%lu vector=%lu" },
	{ DKLOG_PIC_EOI,	"PIC_EOI",
	    "vector=%lu" },
	{ DKLOG_HPET_FIRE,	"HPET_FIRE",
	    "idx=%lu counter=%lu" },
	{ DKLOG_HPET_ARM,	"HPET_ARM",
	    "idx=%lu comparator=%lu" },
	{ DKLOG_HPET_REG_W,	"HPET_REG_W",
	    "offset=%#lx val=%#lx" },
	{ DKLOG_HPET_REG_R,	"HPET_REG_R",
	    "offset=%#lx val=%#lx" },
	{ DKLOG_RTC_INTR,	"RTC_INTR",
	    "reg_c=%#lx type=%lu" },
	{ DKLOG_RTC_REG_W,	"RTC_REG_W",
	    "addr=%#lx val=%#lx" },
	{ DKLOG_RTC_REG_R,	"RTC_REG_R",
	    "addr=%#lx val=%#lx" },
	{ DKLOG_HEARTBEAT,	"HEARTBEAT",
	    "host_elapsed=%lus" },
	{ DKLOG_FENCE_ARM,	"FENCE_ARM",
	    "target=%lu countdown=%#lx pmc_last=%#lx" },
	{ DKLOG_FENCE_NMI,	"FENCE_NMI",
	    "" },
	{ DKLOG_FENCE_FIRE,	"FENCE_FIRE",
	    "" },
	{ DKLOG_FENCE_TIMER,	"FENCE_TIMER",
	    "tag=%lu a=%#lx b=%#lx c=%#lx" },
	{ DKLOG_UART_TX,	"UART_TX",
	    "len=%lu" },
	{ DKLOG_RDTSC_EMU,	"RDTSC_EMU",
	    "vtsc=%#lx rip=%#lx delta=%lu flags=%#lx" },
	{ DKLOG_RUN_CHUNK,	"RUN_CHUNK",
	    "seg=%lu from=%#lx to=%#lx meta=%#lx" },
	{ DKLOG_EXIT_SEQ,	"EXIT_SEQ",
	    "r0=%#lx r1=%#lx r2=%#lx r3=%#lx" },
	{ DKLOG_VMX_CTLS, "VMX_CTLS",
	    "tag=%lu pin=%#lx proc2=%#lx exit=%#lx" },
	{ DKLOG_EXTINT_FAST, "EXTINT_FAST",
	    "tag=%lu a=%#lx b=%#lx c=%#lx" },
	{ DKLOG_RDTSC_USER,	"RDTSC_USER",
	    "prev=%lu delta=%lu flags=%#lx rip=%#lx" },
	{ DKLOG_CPUID,		"CPUID",
	    "in_eax=%#lx in_ecx=%#lx out_eax=%#lx out_ecx=%#lx" },
	{ DKLOG_DELAY_TSC_START, "DELAY_TSC_START",
	    "cycles=%lu rip=%#lx vtsc=%#lx" },
	{ DKLOG_DELAY_TSC_SUMMARY, "DELAY_TSC_SUMMARY",
	    "start=%lu end=%lu pause=%lu rdtsc=%lu" },
	{ DKLOG_GPA_TRACE,	"GPA_TRACE",
	    "gpa=%#lx rip=%#lx ftype=%#lx qual=%#lx" },
	{ DKLOG_RUN_PMC,	"RUN_PMC",
	    "prev=%#lx count=%#lx post=%#lx meta=%#lx" },
	{ DKLOG_IO80,		"IO80",
	    "val=%#lx rip=%#lx meta=%#lx" },
	{ DKLOG_IO80_CTX,	"IO80_CTX",
	    "ebr=%lu rdi=%#lx rsi=%#lx rdx=%#lx" },
	{ DKLOG_IO80_REGS,	"IO80_REGS",
	    "rax=%#lx rcx=%#lx rsp=%#lx" },
	{ 0, NULL, NULL }
};

static const struct klog_fmt *
klog_find_fmt(uint32_t event)
{
	const struct klog_fmt *f;

	for (f = klog_formats; f->name != NULL; f++) {
		if (f->event == event)
			return (f);
	}
	return (NULL);
}

static void
klog_decode_entry(const struct dhyve_klog_entry *ent)
{
	const struct klog_fmt *f;
	char buf[256];
	int off;

	/*
	 * Special-case UART_TX: unpack the char buffer and emit
	 * it as a "det_uart: TX ..." log line, matching the format
	 * produced by det_uart_write() for the non-in-kernel path.
	 */
	if (ent->event == DKLOG_UART_TX) {
		uint64_t len = ent->data[0];
		uint64_t d[3];
		char txbuf[DKLOG_UART_TX_MAX_CHARS + 1];
		uint64_t i;

		if (len > DKLOG_UART_TX_MAX_CHARS)
			len = DKLOG_UART_TX_MAX_CHARS;

		d[0] = ent->data[1];
		d[1] = ent->data[2];
		d[2] = ent->data[3];

		for (i = 0; i < len; i++) {
			uint64_t di = i / 8;
			uint64_t bi = i % 8;
			txbuf[i] = (char)((d[di] >> (bi * 8)) & 0xFF);
		}
		txbuf[len] = '\0';

		dhyve_log_det_uart_tx(txbuf);
		return;
	}

	f = klog_find_fmt(ent->event);

	off = snprintf(buf, sizeof(buf),
	    klog_prefix_uses_vtsc(ent->event) ?
	    "[klog vcpu=%u vtsc=%lu] " :
	    "[klog vcpu=%u branch=%lu] ",
	    ent->vcpuid, (unsigned long)klog_prefix_value(ent));

	if (f != NULL) {
		off += snprintf(buf + off, sizeof(buf) - off, "%s ", f->name);
		/*
		 * Special-case VMEXIT to show the EXIT_REASON name
		 * instead of just a raw number.
		 */
		if (ent->event == DKLOG_VMEXIT) {
			unsigned reason = (unsigned)ent->data[0];
			snprintf(buf + off, sizeof(buf) - off,
			    "reason=%s(%u) rip=%#lx",
			    vmx_exit_reason_name(reason), reason,
			    (unsigned long)ent->data[1]);
		} else if (ent->event == DKLOG_FENCE_TIMER) {
			unsigned long tag;

			tag = (unsigned long)ent->data[0];
			switch (tag) {
			case 1:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=lapic branch_target=%#lx base=%#lx target=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 2:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=lapic period_ticks=%#lx target_ticks=%#lx div=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 3:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=pit branch_target=%#lx target=%#lx period_ticks=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 4:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=pit target_ticks=%#lx mode=%#lx initial=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 5:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=hpet branch_target=%#lx base=%#lx config=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 6:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=hpet isr=%#lx t0=%#lx p0=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 7:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=hpet t1=%#lx p1=%#lx t2=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 8:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=hpet p2=%#lx t3=%#lx p3=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 9:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=rtc branch_target=%#lx target=%#lx period=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 10:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=rtc rega=%#lx regb=%#lx regc=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			default:
				snprintf(buf + off, sizeof(buf) - off,
				    "tag=%lu a=%#lx b=%#lx c=%#lx",
				    tag,
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			}
		} else if (ent->event == DKLOG_EXTINT_FAST) {
			unsigned long tag;

			tag = (unsigned long)ent->data[0];
			switch (tag) {
			case 1:
			case 4:
				snprintf(buf + off, sizeof(buf) - off,
				    "phase=%s rip=%#lx linked=%#lx trace_off=%#lx",
				    tag == 1 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 2:
			case 5:
				snprintf(buf + off, sizeof(buf) - off,
				    "phase=%s dst=%#lx dst_base=%#lx src_ptr=%#lx",
				    tag == 2 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 3:
			case 6:
				snprintf(buf + off, sizeof(buf) - off,
				    "phase=%s words=%#lx match=%#lx src_base=%#lx",
				    tag == 3 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 7:
				snprintf(buf + off, sizeof(buf) - off,
				    "phase=%s bitbuf=%#lx in=%#lx out_end=%#lx",
				    "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 8:
				snprintf(buf + off, sizeof(buf) - off,
				    "phase=post extra=%#lx b=%#lx c=%#lx",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 11:
			case 15:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=table phase=%s rip=%#lx linked=%#lx trace_off=%#lx",
				    tag == 11 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 12:
			case 16:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=table phase=%s table=%#lx idx=%#lx code=%#lx",
				    tag == 12 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 13:
			case 17:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=table phase=%s sym=%#lx bits=%#lx op=%#lx",
				    tag == 13 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 14:
			case 18:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=table phase=%s count=%#lx mask=%#lx step=%#lx",
				    tag == 14 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 21:
			case 25:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=fastdecode phase=%s rip=%#lx linked=%#lx trace_off=%#lx",
				    tag == 21 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 22:
			case 26:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=fastdecode phase=%s dst=%#lx bitbuf=%#lx sym=%#lx",
				    tag == 22 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 23:
			case 27:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=fastdecode phase=%s words=%#lx match=%#lx bits=%#lx",
				    tag == 23 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 24:
			case 28:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=fastdecode phase=%s in=%#lx out=%#lx lmask=%#lx",
				    tag == 24 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			case 31:
			case 35:
				snprintf(buf + off, sizeof(buf) - off,
				    "ctx=other phase=%s rip=%#lx linked=%#lx trace_off=%#lx",
				    tag == 31 ? "pre" : "post",
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			default:
				snprintf(buf + off, sizeof(buf) - off,
				    "tag=%lu a=%#lx b=%#lx c=%#lx",
				    tag,
				    (unsigned long)ent->data[1],
				    (unsigned long)ent->data[2],
				    (unsigned long)ent->data[3]);
				break;
			}
		} else {
			/*
			 * Format the data fields.  The format strings
			 * use %lu/%#lx for the uint64_t data values.
			 */
			snprintf(buf + off, sizeof(buf) - off, f->fmt,
			    (unsigned long)ent->data[0],
			    (unsigned long)ent->data[1],
			    (unsigned long)ent->data[2],
			    (unsigned long)ent->data[3]);
		}
	} else {
		snprintf(buf + off, sizeof(buf) - off,
		    "UNKNOWN_%#x d0=%lu d1=%lu d2=%lu d3=%lu",
		    ent->event,
		    (unsigned long)ent->data[0],
		    (unsigned long)ent->data[1],
		    (unsigned long)ent->data[2],
		    (unsigned long)ent->data[3]);
	}


	if (ent->event == DKLOG_FENCE_NMI)
		in_fence_nmi_window = true;
	if (ent->event == DKLOG_FENCE_FIRE)
		in_fence_nmi_window = false;

	/*
	 * PMC_DELTA contains per-exit branch deltas that vary with host
	 * interrupt timing.  HEARTBEAT contains host wall-clock time.
	 * Both are non-deterministic.
	 */
	if (ent->event == DKLOG_PMC_DELTA ||
	    ent->event == DKLOG_HEARTBEAT ||
	    in_fence_nmi_window)
		dhyve_log_nondet(DHYVE_LOG_DEBUG, "%s", buf);
	else
		dhyve_log_det(DHYVE_LOG_DEBUG, "%s", buf);
}

/*
 * Drain all available entries from the kernel ring buffer.
 * Returns the total number of entries drained.
 */
static uint32_t
klog_drain_all(void)
{
	uint32_t total, num_entries, overflow, watermark;
	uint32_t i;
	int error;

	total = 0;

	for (;;) {
		error = vm_klog_read(drain_ctx, drain_batch,
		    KLOG_DRAIN_BATCH, &num_entries, &overflow, &watermark);
		if (error != 0)
			break;

		if (overflow > 0) {
			dhyve_log_nondet(DHYVE_LOG_DEBUG,
			    "[klog] WARNING: %u entries lost to overflow",
			    overflow);
		}

		if (num_entries == 0)
			break;

		for (i = 0; i < num_entries; i++)
			klog_decode_entry(&drain_batch[i]);

		total += num_entries;

		/*
		 * If we got a full batch, there may be more entries.
		 * Loop again immediately.
		 */
		if (num_entries < KLOG_DRAIN_BATCH)
			break;
	}

	return (total);
}

/*
 * Synchronously drain all pending klog entries.
 */
void
dhyve_klog_drain_sync(void)
{

	if (!drain_started)
		return;

	klog_drain_all();
}

int
dhyve_klog_drain_start(struct vmctx *ctx)
{
	int error;

	if (drain_started)
		return (-1);

	drain_ctx = ctx;

	/* Enable klog in the kernel */
	error = vm_klog_enable(ctx);
	if (error != 0) {
		dhyve_log_nondet(DHYVE_LOG_DEBUG,
		    "[klog] failed to enable kernel log: %s",
		    strerror(errno));
		return (-1);
	}

	drain_batch = calloc(KLOG_DRAIN_BATCH,
	    sizeof(struct dhyve_klog_entry));
	if (drain_batch == NULL) {
		dhyve_log_nondet(DHYVE_LOG_DEBUG,
		    "[klog] failed to allocate batch buffer");
		vm_klog_disable(ctx);
		return (-1);
	}

	drain_started = true;

	dhyve_log_nondet(DHYVE_LOG_DEBUG,
	    "[klog] drain initialized (batch=%u entries, %lu KB)",
	    KLOG_DRAIN_BATCH,
	    (unsigned long)(KLOG_DRAIN_BATCH *
	    sizeof(struct dhyve_klog_entry)) / 1024);

	return (0);
}

/*
 * Stop klog draining.
 */
void
dhyve_klog_drain_stop(void)
{

	if (!drain_started)
		return;

	/* Final drain: read any remaining entries */
	klog_drain_all();

	vm_klog_disable(drain_ctx);

	free(drain_batch);
	drain_batch = NULL;

	drain_started = false;
	drain_ctx = NULL;

	dhyve_log_nondet(DHYVE_LOG_DEBUG, "[klog] drain stopped");
}
