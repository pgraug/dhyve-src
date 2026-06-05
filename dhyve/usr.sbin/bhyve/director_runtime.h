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

#ifndef _DIRECTOR_RUNTIME_H_
#define	_DIRECTOR_RUNTIME_H_

#include <sys/types.h>

#include <stdbool.h>
#include <stdint.h>

struct vm_exit;
struct vcpu;

enum director_stop_kind {
	DIRECTOR_STOP_READY = 1,
	DIRECTOR_STOP_PROBE = 2,
	DIRECTOR_STOP_FENCE = 3,
	DIRECTOR_STOP_LOG_PATTERN = 4,
};

int	director_runtime_init(void);
void	director_runtime_cleanup(void);
bool	director_runtime_enabled(void);
bool	director_runtime_stop_pending(void);
bool	director_runtime_should_stop_probe(uint64_t probe_id);
int	director_runtime_record_stop(enum director_stop_kind kind,
	    int vcpuid, const struct vm_exit *vme, uint64_t probe_id,
	    uint64_t arg0, uint64_t arg1, uint64_t arg2);
int	director_runtime_arm_fence(struct vcpu *vcpu, uint64_t target);
int	director_runtime_handle_stop(void);
bool	director_runtime_debug_pending(void);
int	director_runtime_handle_debug(int vcpuid,
    const struct vm_exit *vme);
int	director_runtime_inject_pause_trap(void);
bool	director_runtime_log_pattern_matched(void);
enum director_stop_kind	director_runtime_get_log_pattern_kind(void);
void	director_runtime_clear_log_pattern(void);
void	director_runtime_check_log_patterns(const char *line);

#endif /* !_DIRECTOR_RUNTIME_H_ */
