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
#include <ctype.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <vmmapi.h>

#include "dhyve_log.h"

/*
 * Logging state
 */
static FILE *log_file;
static uint32_t log_mask = DHYVE_LOG_ALL;
static uint64_t det_counter;
static pthread_mutex_t log_mutex = PTHREAD_MUTEX_INITIALIZER;
static bool log_initialized;

/*
 * FNV-1a hash constants for 64-bit
 */
#define FNV_OFFSET_BASIS	0xcbf29ce484222325ULL
#define FNV_PRIME		0x100000001b3ULL

int
dhyve_log_init(const char *logfile, uint32_t mask)
{

	pthread_mutex_lock(&log_mutex);

	if (log_initialized) {
		pthread_mutex_unlock(&log_mutex);
		return (-1);
	}

	if (logfile != NULL) {
		log_file = fopen(logfile, "w");
		if (log_file == NULL) {
			pthread_mutex_unlock(&log_mutex);
			return (-1);
		}
		/* Line buffering for log file */
		setvbuf(log_file, NULL, _IOLBF, 0);
	} else {
		log_file = stderr;
	}

	log_mask = mask;
	det_counter = 0;
	log_initialized = true;

	pthread_mutex_unlock(&log_mutex);

	return (0);
}

void
dhyve_log_close(void)
{

	pthread_mutex_lock(&log_mutex);

	if (log_initialized && log_file != NULL && log_file != stderr) {
		fclose(log_file);
	}

	log_file = NULL;
	log_initialized = false;

	pthread_mutex_unlock(&log_mutex);
}

void
dhyve_log_set_mask(uint32_t mask)
{

	pthread_mutex_lock(&log_mutex);
	log_mask = mask;
	pthread_mutex_unlock(&log_mutex);
}

uint64_t
dhyve_log_get_counter(void)
{
	uint64_t val;

	pthread_mutex_lock(&log_mutex);
	val = det_counter;
	pthread_mutex_unlock(&log_mutex);

	return (val);
}

void
dhyve_log_det(uint32_t event_type, const char *fmt, ...)
{
	va_list ap;

	pthread_mutex_lock(&log_mutex);

	if (!log_initialized) {
		/* Auto-initialize to stderr if not explicitly initialized */
		log_file = stderr;
		log_initialized = true;
	}

	if ((event_type & log_mask) == 0) {
		pthread_mutex_unlock(&log_mutex);
		return;
	}

	det_counter++;

	fprintf(log_file, "[det_counter=%lu] ", (unsigned long)det_counter);

	va_start(ap, fmt);
	vfprintf(log_file, fmt, ap);
	va_end(ap);

	fprintf(log_file, "\n");

	pthread_mutex_unlock(&log_mutex);
}

void
dhyve_log_det_uart_tx(const char *line)
{
	const char *body;
	char norm[1024];
	int n;

	body = line;
	while (*body == ' ' || *body == '\t' || *body == '\r')
		body++;
	if (body[0] == '[') {
		const char *end;

		end = strchr(body, ']');
		if (end != NULL && end > body + 1) {
			const char *p;
			bool looks_like_timestamp;

			looks_like_timestamp = true;
			for (p = body + 1; p < end; p++) {
				if (!isdigit((unsigned char)*p) && *p != '.' &&
				    *p != ' ')
					looks_like_timestamp = false;
			}
			if (looks_like_timestamp) {
				body = end + 1;
				while (*body == ' ' || *body == '\t')
					body++;
			}
		}
	}

	n = snprintf(norm, sizeof(norm), "det_uart: TX \"%s\"", body);
	if (n < 0 || (size_t)n >= sizeof(norm))
		dhyve_log_det(DHYVE_LOG_IO, "det_uart: TX \"<truncated>\"");
	else
		dhyve_log_det(DHYVE_LOG_IO, "%s", norm);
}

void
dhyve_log_nondet(uint32_t event_type, const char *fmt, ...)
{
	va_list ap;

	pthread_mutex_lock(&log_mutex);

	if (!log_initialized) {
		log_file = stderr;
		log_initialized = true;
	}

	if ((event_type & log_mask) == 0) {
		pthread_mutex_unlock(&log_mutex);
		return;
	}

	/* Non-deterministic events don't increment counter */
	fprintf(log_file, "[non_det] ");

	va_start(ap, fmt);
	vfprintf(log_file, fmt, ap);
	va_end(ap);

	fprintf(log_file, "\n");

	pthread_mutex_unlock(&log_mutex);
}

void
dhyve_log_state_hash(const char *label, uint64_t hash)
{

	dhyve_log_det(DHYVE_LOG_STATE, "STATE_HASH %s=%#lx",
	    label, (unsigned long)hash);
}

/*
 * FNV-1a hash implementation.
 */
uint64_t
dhyve_hash_memory(const void *data, size_t len)
{
	const uint8_t *p;
	uint64_t hash;
	size_t i;

	hash = FNV_OFFSET_BASIS;
	p = (const uint8_t *)data;

	for (i = 0; i < len; i++) {
		hash ^= p[i];
		hash *= FNV_PRIME;
	}

	return (hash);
}

/*
 * Hash vCPU register state.
 */
uint64_t
dhyve_hash_registers(struct vcpu *vcpu)
{
	uint64_t regs[16];
	uint64_t hash;
	int error;

	/*
	 * Read all general-purpose registers
	 */
	error = vm_get_register(vcpu, VM_REG_GUEST_RAX, &regs[0]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_RBX, &regs[1]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_RCX, &regs[2]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_RDX, &regs[3]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_RSI, &regs[4]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_RDI, &regs[5]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_RBP, &regs[6]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_RSP, &regs[7]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_R8, &regs[8]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_R9, &regs[9]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_R10, &regs[10]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_R11, &regs[11]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_R12, &regs[12]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_R13, &regs[13]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_R14, &regs[14]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_R15, &regs[15]);
	assert(error == 0);

	hash = dhyve_hash_memory(regs, sizeof(regs));

	/*
	 * Add RIP and RFLAGS
	 */
	error = vm_get_register(vcpu, VM_REG_GUEST_RIP, &regs[0]);
	assert(error == 0);
	error = vm_get_register(vcpu, VM_REG_GUEST_RFLAGS, &regs[1]);
	assert(error == 0);

	/* Combine with existing hash */
	hash ^= dhyve_hash_memory(regs, 2 * sizeof(uint64_t));
	hash *= FNV_PRIME;

	return (hash);
}
