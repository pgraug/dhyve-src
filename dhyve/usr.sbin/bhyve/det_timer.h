/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
 * All rights reserved.
 */

#ifndef _DET_TIMER_H_
#define	_DET_TIMER_H_

#include <stdbool.h>
#include <stdint.h>

struct vmctx;

struct det_timer_state {
	bool		vlapic_det_enabled;
	uint64_t	vlapic_det_vtsc;
	uint64_t	vlapic_det_base_tsc;
	uint64_t	vlapic_det_target;
	uint64_t	vlapic_det_period_ticks;
	uint64_t	vlapic_det_target_ticks;
	uint64_t	vlapic_det_divisor;
	uint32_t	vlapic_ccr;
	uint32_t	vlapic_icr_timer;
	uint32_t	vlapic_dcr_timer;

	bool		vatpit_det_enabled;
	uint64_t	vatpit_det_vtsc;
	uint64_t	vatpit_det_target;
	uint64_t	vatpit_det_period_ticks;
	uint64_t	vatpit_det_target_ticks;
	int		vatpit_det_mode;
	uint16_t	vatpit_initial;

	bool		vhpet_det_enabled;
	uint64_t	vhpet_det_vtsc;
	uint64_t	vhpet_det_countbase_tsc;
	uint64_t	vhpet_config;
	uint64_t	vhpet_isr;
	uint64_t	vhpet_timer_target[4];
	uint64_t	vhpet_timer_period[4];

	bool		vrtc_det_enabled;
	uint64_t	vrtc_det_vtsc;
	uint64_t	vrtc_det_target;
	uint64_t	vrtc_det_period;
	uint8_t		vrtc_reg_a;
	uint8_t		vrtc_reg_b;
	uint8_t		vrtc_reg_c;
};

int	det_timer_capture_state(struct vmctx *ctx,
    struct det_timer_state *state);
int	det_timer_write_state_file(int fd, uint64_t branch_count,
    const struct det_timer_state *state);

#endif
