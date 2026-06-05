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

#ifndef _DHYVE_LOG_H_
#define _DHYVE_LOG_H_

#include <sys/types.h>

#include <stdbool.h>
#include <stdint.h>

/*
 * Log event types - used for filtering and analysis
 */
#define DHYVE_LOG_VMCALL	0x0001	/* VMCALL hypercalls */
#define DHYVE_LOG_VMEXIT	0x0002	/* VM exits */
#define DHYVE_LOG_VTIME		0x0004	/* Virtual time events */
#define DHYVE_LOG_IO		0x0008	/* I/O events */
#define DHYVE_LOG_SNAPSHOT	0x0010	/* Snapshot operations */
#define DHYVE_LOG_FAULT		0x0020	/* Fault injection */
#define DHYVE_LOG_STATE		0x0040	/* State hash logs */
#define DHYVE_LOG_DEBUG		0x0080	/* Debug messages */
#define DHYVE_LOG_EVENT		0x0100	/* Deterministic event scheduler */
#define DHYVE_LOG_NET		0x0200	/* Deterministic network */
#define DHYVE_LOG_ALL		0xFFFF	/* All events */

/*
 * Initialize the logging subsystem.
 *
 * @param logfile  Path to log file, or NULL for stderr
 * @param mask     Bitmask of event types to log (DHYVE_LOG_*)
 * @return 0 on success, -1 on error
 */
int dhyve_log_init(const char *logfile, uint32_t mask);

/*
 * Close the logging subsystem.
 */
void dhyve_log_close(void);

/*
 * Set the log event mask.
 */
void dhyve_log_set_mask(uint32_t mask);

/*
 * Get the current deterministic counter value.
 */
uint64_t dhyve_log_get_counter(void);

/*
 * Log a deterministic event. This increments the deterministic counter.
 *
 * @param event_type  One of DHYVE_LOG_* constants
 * @param fmt         Printf-style format string
 * @param ...         Format arguments
 */
void dhyve_log_det(uint32_t event_type, const char *fmt, ...)
    __attribute__((format(printf, 2, 3)));

void dhyve_log_det_uart_tx(const char *line);

/*
 * Log a non-deterministic event (for debugging only, not compared).
 *
 * @param event_type  One of DHYVE_LOG_* constants
 * @param fmt         Printf-style format string
 * @param ...         Format arguments
 */
void dhyve_log_nondet(uint32_t event_type, const char *fmt, ...)
    __attribute__((format(printf, 2, 3)));

/*
 * Log state hash at a checkpoint. This is used to detect divergence.
 *
 * @param label       Checkpoint label (e.g., "vmcall_enter")
 * @param hash        State hash value
 */
void dhyve_log_state_hash(const char *label, uint64_t hash);

/*
 * Compute a simple hash of a memory region.
 *
 * @param data  Pointer to data
 * @param len   Length in bytes
 * @return 64-bit hash value
 */
uint64_t dhyve_hash_memory(const void *data, size_t len);

/*
 * Compute hash of vCPU register state.
 *
 * @param vcpu  vCPU handle
 * @return 64-bit hash value
 */
struct vcpu;
uint64_t dhyve_hash_registers(struct vcpu *vcpu);

/*
 * VM_EXITCODE_* name table (bhyve exitcode enum).
 * Must match enum vm_exitcode in <machine/vmm.h>.
 */
static inline const char *
vm_exitcode_name(unsigned code)
{
	static const char *names[] = {
		[0]  = "INOUT",
		[1]  = "VMX",
		[2]  = "BOGUS",
		[3]  = "RDMSR",
		[4]  = "WRMSR",
		[5]  = "HLT",
		[6]  = "MTRAP",
		[7]  = "PAUSE",
		[8]  = "PAGING",
		[9]  = "INST_EMUL",
		[10] = "SPINUP_AP",
		[11] = "DEPRECATED1",
		[12] = "RENDEZVOUS",
		[13] = "IOAPIC_EOI",
		[14] = "SUSPENDED",
		[15] = "INOUT_STR",
		[16] = "TASK_SWITCH",
		[17] = "MONITOR",
		[18] = "MWAIT",
		[19] = "SVM",
		[20] = "REQIDLE",
		[21] = "DEBUG",
		[22] = "VMINSN",
		[23] = "BPT",
		[24] = "IPI",
		[25] = "DB",
		[26] = "VMCALL",
		[27] = "RDTSC",
		[28] = "RDRAND",
		[29] = "DET_FENCE",
	};
	if (code < sizeof(names) / sizeof(names[0]) &&
	    names[code] != 0)
		return (names[code]);
	return ("?");
}

/*
 * Convenience macros for common log operations.
 */
#define DHYVE_LOG_VMCALL_ENTRY(nr, rbx, rcx, rdx) \
	dhyve_log_det(DHYVE_LOG_VMCALL, \
	    "VMCALL nr=%#lx rbx=%#lx rcx=%#lx rdx=%#lx", \
	    (unsigned long)(nr), (unsigned long)(rbx), \
	    (unsigned long)(rcx), (unsigned long)(rdx))

#define DHYVE_LOG_VMCALL_EXIT(nr, result) \
	dhyve_log_det(DHYVE_LOG_VMCALL, \
	    "VMCALL_RET nr=%#lx result=%#lx", \
	    (unsigned long)(nr), (unsigned long)(result))

#define DHYVE_LOG_VMEXIT_REASON(reason, rip) \
	dhyve_log_det(DHYVE_LOG_VMEXIT, \
	    "VMEXIT reason=%s(%u) rip=%#lx", \
	    vm_exitcode_name((unsigned)(reason)), \
	    (unsigned)(reason), (unsigned long)(rip))

#define DHYVE_LOG_VTIME_ADVANCE(old_ns, new_ns, branches) \
	dhyve_log_det(DHYVE_LOG_VTIME, \
	    "VTIME %lu -> %lu (+%lu branches)", \
	    (unsigned long)(old_ns), (unsigned long)(new_ns), \
	    (unsigned long)(branches))

#define DHYVE_DBG(fmt, ...) \
	dhyve_log_nondet(DHYVE_LOG_DEBUG, fmt, ##__VA_ARGS__)

#endif /* _DHYVE_LOG_H_ */
