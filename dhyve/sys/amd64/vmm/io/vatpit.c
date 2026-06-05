/*-
 * Copyright (c) 2014 Tycho Nightingale <tycho.nightingale@pluribusnetworks.com>
 * Copyright (c) 2011 NetApp, Inc.
 * All rights reserved.
 * Copyright (c) 2018 Joyent, Inc.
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

#include <sys/cdefs.h>
#include "opt_bhyve_snapshot.h"

#include <sys/param.h>
#include <sys/types.h>
#include <sys/queue.h>
#include <sys/kernel.h>
#include <sys/lock.h>
#include <sys/malloc.h>
#include <sys/mutex.h>
#include <sys/systm.h>

#include <machine/vmm.h>
#include <machine/vmm_snapshot.h>

#include <dev/vmm/vmm_ktr.h>

#include "../intel/vmx.h"
#include "vatpic.h"
#include "vioapic.h"
#include "vatpit.h"
#include "dhyve_klog.h"

static MALLOC_DEFINE(M_VATPIT, "atpit", "bhyve virtual atpit (8254)");

#define	VATPIT_LOCK(vatpit)		mtx_lock_spin(&((vatpit)->mtx))
#define	VATPIT_UNLOCK(vatpit)		mtx_unlock_spin(&((vatpit)->mtx))
#define	VATPIT_LOCKED(vatpit)		mtx_owned(&((vatpit)->mtx))

#define	TIMER_SEL_MASK		0xc0
#define	TIMER_RW_MASK		0x30
#define	TIMER_MODE_MASK		0x0f
#define	TIMER_SEL_READBACK	0xc0

#define	TIMER_STS_OUT		0x80
#define	TIMER_STS_NULLCNT	0x40

#define	TIMER_RB_LCTR		0x20
#define	TIMER_RB_LSTATUS	0x10
#define	TIMER_RB_CTR_2		0x08
#define	TIMER_RB_CTR_1		0x04
#define	TIMER_RB_CTR_0		0x02

#define	TMR2_OUT_STS		0x20

#define	PIT_8254_FREQ		1193182
#define	TIMER_DIV(freq, hz)	(((freq) + (hz) / 2) / (hz))

#define	VATPIT_DET_TICK_NUMERATOR	((uint64_t)PIT_8254_FREQ)
#define	VATPIT_DET_TICK_DENOMINATOR	2000000000ULL

struct vatpit_callout_arg {
	struct vatpit	*vatpit;
	int		channel_num;
};

struct channel {
	int		mode;
	uint16_t	initial;	/* initial counter value */
	struct bintime	now_bt;		/* uptime when counter was loaded */
	uint8_t		cr[2];
	uint8_t		ol[2];
	bool		slatched;	/* status latched */
	uint8_t		status;
	int		crbyte;
	int		olbyte;
	int		frbyte;
	struct callout	callout;
	struct bintime	callout_bt;	/* target time */
	struct vatpit_callout_arg callout_arg;
	uint64_t	det_now_tsc;	/* dhyve: vTSC at counter load */
	uint64_t	det_tick_rem;	/* vTSC->tick remainder at counter load */
};

struct vatpit {
	struct vm	*vm;
	struct mtx	mtx;

	struct bintime	freq_bt;

	struct channel	channel[3];

	/*
	 * dhyve: Deterministic PIT timer (channel 0 only).
	 */
	bool		det_timer_enabled;
	uint64_t	det_vtsc;		/* current canonical vTSC */
	uint64_t	det_timer_target;	/* fire at this canonical vTSC */
	uint64_t	det_timer_period_ticks;	/* PIT ticks between fires */
	uint64_t	det_timer_target_ticks;	/* elapsed PIT ticks at next fire */
	int		det_timer_mode;		/* channel 0 mode at arm */
};

static uint64_t
vatpit_branch_count(struct vatpit *vatpit)
{
	struct vmx_vcpu *vcpu;

	vcpu = vcpu_getcookie(vm_vcpu(vatpit->vm, 0));
	return (vcpu->branch_count_total);
}

static uint64_t vatpit_det_ticks(struct vatpit *vatpit, struct channel *c,
	uint64_t vtsc);
static uint64_t vatpit_det_target(struct channel *c, uint64_t target_ticks);
static uint64_t vatpit_delta_ticks(struct vatpit *vatpit, struct channel *c);
static uint64_t vatpit_det_tick_rem(uint64_t vtsc);
static uint16_t pit_current_count(struct vatpit *vatpit, struct channel *c);

static void pit_timer_start_cntr0(struct vatpit *vatpit);

static uint64_t
vatpit_det_ticks(struct vatpit *vatpit, struct channel *c, uint64_t vtsc)
{
	uint64_t delta_tsc;
	uint64_t total_num;

	if (vtsc >= c->det_now_tsc)
		delta_tsc = vtsc - c->det_now_tsc;
	else
		delta_tsc = 0;

	total_num = delta_tsc * VATPIT_DET_TICK_NUMERATOR;
	total_num += c->det_tick_rem;
	return (total_num / VATPIT_DET_TICK_DENOMINATOR);
}

static uint64_t
vatpit_det_target(struct channel *c, uint64_t target_ticks)
{
	uint64_t delta_ticks;
	uint64_t delta_num;

	delta_ticks = target_ticks;
	delta_num = delta_ticks * VATPIT_DET_TICK_DENOMINATOR;
	if (delta_num <= c->det_tick_rem)
		return (c->det_now_tsc);
	delta_num -= c->det_tick_rem;

	return (c->det_now_tsc +
	    howmany(delta_num, VATPIT_DET_TICK_NUMERATOR));
}

static uint64_t
vatpit_det_tick_rem(uint64_t vtsc)
{
	uint64_t total_num;

	total_num = vtsc * VATPIT_DET_TICK_NUMERATOR;
	return (total_num % VATPIT_DET_TICK_DENOMINATOR);
}

static uint16_t
pit_current_count(struct vatpit *vatpit, struct channel *c)
{
	uint64_t delta_ticks;

	delta_ticks = vatpit_delta_ticks(vatpit, c);

	switch (c->mode) {
	case TIMER_INTTC:
	case TIMER_SWSTROBE:
		if (delta_ticks >= c->initial)
			return (0);
		return (c->initial - delta_ticks);
	case TIMER_RATEGEN:
	case TIMER_SQWAVE:
	default:
		return (c->initial - delta_ticks % c->initial);
	}
}

static bool
pit_timer_running(struct channel *c)
{

	return (c->initial != 0 &&
	    (c->mode == TIMER_INTTC || c->mode == TIMER_RATEGEN));
}

static uint64_t
vatpit_delta_ticks(struct vatpit *vatpit, struct channel *c)
{
	struct bintime delta;
	uint64_t result;

	if (vatpit->det_timer_enabled) {
		result = vatpit_det_ticks(vatpit, c, vatpit->det_vtsc);
		return (result);
	}

	binuptime(&delta);
	bintime_sub(&delta, &c->now_bt);

	result = delta.sec * PIT_8254_FREQ;
	result += delta.frac / vatpit->freq_bt.frac;

	return (result);
}

static int
vatpit_get_out(struct vatpit *vatpit, int channel)
{
	struct channel *c;
	uint64_t delta_ticks;
	int out;

	c = &vatpit->channel[channel];

	switch (c->mode) {
	case TIMER_INTTC:
		delta_ticks = vatpit_delta_ticks(vatpit, c);
		out = (delta_ticks >= c->initial);
		break;
	case TIMER_SWSTROBE:
		delta_ticks = vatpit_delta_ticks(vatpit, c);
		out = (delta_ticks != c->initial);
		break;
	default:
		out = 0;
		break;
	}

	return (out);
}

static void
vatpit_callout_handler(void *a)
{
	struct vatpit_callout_arg *arg = a;
	struct vatpit *vatpit;
	struct callout *callout;
	struct channel *c;

	vatpit = arg->vatpit;
	c = &vatpit->channel[arg->channel_num];
	callout = &c->callout;

	VM_CTR1(vatpit->vm, "atpit t%d fired", arg->channel_num);

	VATPIT_LOCK(vatpit);

	if (callout_pending(callout))		/* callout was reset */
		goto done;

	if (!callout_active(callout))		/* callout was stopped */
		goto done;

	callout_deactivate(callout);

	if (c->mode == TIMER_RATEGEN) {
		pit_timer_start_cntr0(vatpit);
	}

	vatpic_pulse_irq(vatpit->vm, 0);
	vioapic_pulse_irq(vatpit->vm, 2);

done:
	VATPIT_UNLOCK(vatpit);
	return;
}

static void
pit_timer_start_cntr0(struct vatpit *vatpit)
{
	struct channel *c;
	struct bintime now, delta;
	sbintime_t precision;

	c = &vatpit->channel[0];
	if (c->initial == 0)
		return;

	if (vatpit->det_timer_enabled) {
		/*
		 * dhyve: Deterministic timer mode.  Convert the PIT
		 * counter value to an exact vTSC target using
		 * fixed-point PIT ticks per branch.
		 */
		vatpit->det_timer_period_ticks = c->initial;
		vatpit->det_timer_target_ticks = c->initial;
		vatpit->det_timer_target = vatpit_det_target(c,
		    vatpit->det_timer_target_ticks);
		vatpit->det_timer_mode = c->mode;
		DHYVE_KLOG_PIT_ARM(vatpit->vm, -1,
		    vatpit_branch_count(vatpit), c->initial, c->mode);
		return;
	}

	delta.sec = 0;
	delta.frac = vatpit->freq_bt.frac * c->initial;
	bintime_add(&c->callout_bt, &delta);
	precision = bttosbt(delta) >> tc_precexp;

	/*
	 * Reset 'callout_bt' if the time that the callout
	 * was supposed to fire is more than 'c->initial'
	 * ticks in the past.
	 */
	binuptime(&now);
	if (bintime_cmp(&c->callout_bt, &now, <)) {
		c->callout_bt = now;
		bintime_add(&c->callout_bt, &delta);
	}

	callout_reset_sbt(&c->callout, bttosbt(c->callout_bt),
	    precision, vatpit_callout_handler, &c->callout_arg,
	    C_ABSOLUTE);
}

static uint16_t
pit_update_counter(struct vatpit *vatpit, struct channel *c, bool latch)
{
	uint16_t lval;

	/* cannot latch a new value until the old one has been consumed */
	if (latch && c->olbyte != 0)
		return (0);

	if (c->initial == 0) {
		/*
		 * This is possibly an o/s bug - reading the value of
		 * the timer without having set up the initial value.
		 *
		 * The original user-space version of this code set
		 * the timer to 100hz in this condition; do the same
		 * here.
		 */
		c->initial = TIMER_DIV(PIT_8254_FREQ, 100);
		binuptime(&c->now_bt);
		c->det_now_tsc = vatpit->det_vtsc;
		c->det_tick_rem = vatpit_det_tick_rem(vatpit->det_vtsc);
		c->status &= ~TIMER_STS_NULLCNT;
	}

	lval = pit_current_count(vatpit, c);

	if (latch) {
		c->olbyte = 2;
		c->ol[1] = lval;		/* LSB */
		c->ol[0] = lval >> 8;		/* MSB */
	}

	return (lval);
}

static int
pit_readback1(struct vatpit *vatpit, int channel, uint8_t cmd)
{
	struct channel *c;

	c = &vatpit->channel[channel];

	/*
	 * Latch the count/status of the timer if not already latched.
	 * N.B. that the count/status latch-select bits are active-low.
	 */
	if (!(cmd & TIMER_RB_LCTR) && !c->olbyte) {
		(void) pit_update_counter(vatpit, c, true);
	}

	if (!(cmd & TIMER_RB_LSTATUS) && !c->slatched) {
		c->slatched = true;
		/*
		 * For mode 0, see if the elapsed time is greater
		 * than the initial value - this results in the
		 * output pin being set to 1 in the status byte.
		 */
		if (c->mode == TIMER_INTTC && vatpit_get_out(vatpit, channel))
			c->status |= TIMER_STS_OUT;
		else
			c->status &= ~TIMER_STS_OUT;
	}

	return (0);
}

static int
pit_readback(struct vatpit *vatpit, uint8_t cmd)
{
	int error;

	/*
	 * The readback command can apply to all timers.
	 */
	error = 0;
	if (cmd & TIMER_RB_CTR_0)
		error = pit_readback1(vatpit, 0, cmd);
	if (!error && cmd & TIMER_RB_CTR_1)
		error = pit_readback1(vatpit, 1, cmd);
	if (!error && cmd & TIMER_RB_CTR_2)
		error = pit_readback1(vatpit, 2, cmd);

	return (error);
}

static int
vatpit_update_mode(struct vatpit *vatpit, uint8_t val)
{
	struct channel *c;
	int sel, rw, mode;

	sel = val & TIMER_SEL_MASK;
	rw = val & TIMER_RW_MASK;
	mode = val & TIMER_MODE_MASK;

	if (sel == TIMER_SEL_READBACK)
		return (pit_readback(vatpit, val));

	if (rw != TIMER_LATCH && rw != TIMER_16BIT)
		return (-1);

	if (rw != TIMER_LATCH) {
		/*
		 * Counter mode is not affected when issuing a
		 * latch command.
		 */
		if (mode != TIMER_INTTC &&
		    mode != TIMER_RATEGEN &&
		    mode != TIMER_SQWAVE &&
		    mode != TIMER_SWSTROBE)
			return (-1);
	}

	c = &vatpit->channel[sel >> 6];
	if (rw == TIMER_LATCH)
		pit_update_counter(vatpit, c, true);
	else {
		c->mode = mode;
		c->olbyte = 0;	/* reset latch after reprogramming */
		c->status |= TIMER_STS_NULLCNT;
	}

	return (0);
}

/*
 * dhyve: Enable or disable deterministic PIT timer mode.
 */
void
vatpit_set_det_timer(struct vatpit *vatpit, bool enable)
{

	VATPIT_LOCK(vatpit);
	vatpit->det_timer_enabled = enable;
	vatpit->det_vtsc = 0;
	vatpit->det_timer_target = 0;
	vatpit->det_timer_period_ticks = 0;
	vatpit->det_timer_target_ticks = 0;
	vatpit->det_timer_mode = 0;
	VATPIT_UNLOCK(vatpit);
}

/*
 * dhyve: Update the PIT's canonical vTSC snapshot.
 */
void
vatpit_update_det_tsc(struct vatpit *vatpit, uint64_t vtsc)
{

	vatpit->det_vtsc = vtsc;
}

/*
 * dhyve: Deterministic PIT timer check.
 * Returns true if the timer fired (IRQ pulsed).
 */
bool
vatpit_det_timer_check(struct vatpit *vatpit, uint64_t branch_count,
	uint64_t vtsc)
{
	uint64_t target;
	uint64_t target_ticks;
	uint64_t period_ticks;
	int mode;
	bool fired;

	fired = false;
	VATPIT_LOCK(vatpit);
	vatpit->det_vtsc = vtsc;
	if (!vatpit->det_timer_enabled || vatpit->det_timer_target == 0) {
		VATPIT_UNLOCK(vatpit);
		return (false);
	}
	target = vatpit->det_timer_target;
	target_ticks = vatpit->det_timer_target_ticks;
	period_ticks = vatpit->det_timer_period_ticks;
	mode = vatpit->det_timer_mode;

	if (vtsc >= target) {
		DHYVE_KLOG_PIT_FIRE(vatpit->vm, -1,
		    branch_count, vtsc, target, mode);
		vatpic_pulse_irq(vatpit->vm, 0);
		vioapic_pulse_irq(vatpit->vm, 2);

		if (mode == TIMER_RATEGEN && period_ticks != 0) {
			do {
				target_ticks += period_ticks;
				vatpit->det_timer_target_ticks = target_ticks;
				vatpit->det_timer_target = vatpit_det_target(&vatpit->channel[0],
				    target_ticks);
			} while (vatpit->det_timer_target <= vtsc);
		} else {
			vatpit->det_timer_target = 0;
			vatpit->det_timer_target_ticks = 0;
		}
		fired = true;
	}
	VATPIT_UNLOCK(vatpit);

	return (fired);
}

/*
 * dhyve: Return the deterministic PIT timer target.
 * Returns 0 if the timer is not armed.
 */
uint64_t
vatpit_det_timer_target(struct vatpit *vatpit)
{
	uint64_t target;

	VATPIT_LOCK(vatpit);
	if (!vatpit->det_timer_enabled || vatpit->det_timer_target == 0) {
		VATPIT_UNLOCK(vatpit);
		return (0);
	}
	target = vatpit->det_timer_target;
	VATPIT_UNLOCK(vatpit);
	return (target);
}

void
vatpit_det_timer_state(struct vatpit *vatpit, uint64_t *vtsc,
    uint64_t *target, uint64_t *period_ticks, uint64_t *target_ticks,
    int *mode, uint16_t *initial, bool *enabled)
{

	VATPIT_LOCK(vatpit);
	*vtsc = vatpit->det_vtsc;
	*target = vatpit->det_timer_target;
	*period_ticks = vatpit->det_timer_period_ticks;
	*target_ticks = vatpit->det_timer_target_ticks;
	*mode = vatpit->det_timer_mode;
	*initial = vatpit->channel[0].initial;
	*enabled = vatpit->det_timer_enabled;
	VATPIT_UNLOCK(vatpit);
}

int
vatpit_handler(struct vm *vm, bool in, int port, int bytes, uint32_t *eax)
{
	struct vatpit *vatpit;
	struct channel *c;
	uint8_t val;
	int error;

	vatpit = vm_atpit(vm);

	if (bytes != 1)
		return (-1);

	val = *eax;

	if (port == TIMER_MODE) {
		if (in) {
			VM_CTR0(vatpit->vm, "vatpit attempt to read mode");
			return (-1);
		}

		VATPIT_LOCK(vatpit);
		error = vatpit_update_mode(vatpit, val);
		VATPIT_UNLOCK(vatpit);

		return (error);
	}

	/* counter ports */
	KASSERT(port >= TIMER_CNTR0 && port <= TIMER_CNTR2,
	    ("invalid port 0x%x", port));
	c = &vatpit->channel[port - TIMER_CNTR0];

	VATPIT_LOCK(vatpit);
	if (in && c->slatched) {
		/*
		 * Return the status byte if latched
		 */
		*eax = c->status;
		c->slatched = false;
		c->status = 0;
	} else if (in) {
		/*
		 * The spec says that once the output latch is completely
		 * read it should revert to "following" the counter. Use
		 * the free running counter for this case (i.e. Linux
		 * TSC calibration). Assuming the access mode is 16-bit,
		 * toggle the MSB/LSB bit on each read.
		 */
		if (c->olbyte == 0) {
			uint16_t tmp;

			tmp = pit_update_counter(vatpit, c, false);
			if (c->frbyte)
				tmp >>= 8;
			tmp &= 0xff;
			*eax = tmp;
			c->frbyte ^= 1;
		}  else
			*eax = c->ol[--c->olbyte];
	} else {
		c->cr[c->crbyte++] = *eax;
		if (c->crbyte == 2) {
			c->status &= ~TIMER_STS_NULLCNT;
			c->frbyte = 0;
			c->crbyte = 0;
			c->initial = c->cr[0] | (uint16_t)c->cr[1] << 8;
			binuptime(&c->now_bt);
			c->det_now_tsc = vatpit->det_vtsc;
			c->det_tick_rem =
			    vatpit_det_tick_rem(vatpit->det_vtsc);
			/* Start an interval timer for channel 0 */
			if (port == TIMER_CNTR0) {
				c->callout_bt = c->now_bt;
				pit_timer_start_cntr0(vatpit);
			}
			if (c->initial == 0)
				c->initial = 0xffff;
		}
	}
	VATPIT_UNLOCK(vatpit);

	return (0);
}

int
vatpit_nmisc_handler(struct vm *vm, bool in, int port, int bytes,
    uint32_t *eax)
{
	struct vatpit *vatpit;

	vatpit = vm_atpit(vm);

	if (in) {
			VATPIT_LOCK(vatpit);
			if (vatpit_get_out(vatpit, 2))
				*eax = TMR2_OUT_STS;
			else
				*eax = 0;

			VATPIT_UNLOCK(vatpit);
	}

	return (0);
}

struct vatpit *
vatpit_init(struct vm *vm)
{
	struct vatpit *vatpit;
	struct vatpit_callout_arg *arg;
	int i;

	vatpit = malloc(sizeof(struct vatpit), M_VATPIT, M_WAITOK | M_ZERO);
	vatpit->vm = vm;

	mtx_init(&vatpit->mtx, "vatpit lock", NULL, MTX_SPIN);

	FREQ2BT(PIT_8254_FREQ, &vatpit->freq_bt);

	for (i = 0; i < 3; i++) {
		callout_init(&vatpit->channel[i].callout, 1);
		arg = &vatpit->channel[i].callout_arg;
		arg->vatpit = vatpit;
		arg->channel_num = i;
	}

	return (vatpit);
}

void
vatpit_cleanup(struct vatpit *vatpit)
{
	int i;

	for (i = 0; i < 3; i++)
		callout_drain(&vatpit->channel[i].callout);

	mtx_destroy(&vatpit->mtx);
	free(vatpit, M_VATPIT);
}

#ifdef BHYVE_SNAPSHOT
static size_t
vatpit_snapshot_channel_size(bool legacy_format)
{
 	size_t size;

 	size = sizeof(int) + sizeof(uint16_t) + sizeof(time_t) +
 	    sizeof(uint64_t) + 2 + 2 + sizeof(bool) + sizeof(uint8_t) +
 	    sizeof(int);
 	if (!legacy_format)
 		size += sizeof(int);
 	size += sizeof(int) + sizeof(time_t) + sizeof(uint64_t);
 	if (!legacy_format)
 		size += sizeof(uint64_t) * 2;

 	return (size);
}

static size_t
vatpit_snapshot_size(bool legacy_format)
{

 	return (sizeof(time_t) + sizeof(uint64_t) +
 	    nitems(((struct vatpit *)0)->channel) *
 	    vatpit_snapshot_channel_size(legacy_format) + sizeof(bool) +
 	    sizeof(uint64_t) * 4 + sizeof(int));
}

int
vatpit_snapshot(struct vatpit *vatpit, struct vm_snapshot_meta *meta)
{
	bool legacy_format;
	int ret;
	int i;
	size_t snapshot_size;
	struct channel *channel;

	ret = 0;
	legacy_format = false;
	if (meta->op == VM_SNAPSHOT_RESTORE) {
		snapshot_size = meta->buffer.buf_size;
		if (snapshot_size == vatpit_snapshot_size(true))
			legacy_format = true;
		else if (snapshot_size != vatpit_snapshot_size(false))
			return (EINVAL);
	}

	SNAPSHOT_VAR_OR_LEAVE(vatpit->freq_bt.sec, meta, ret, done);
	SNAPSHOT_VAR_OR_LEAVE(vatpit->freq_bt.frac, meta, ret, done);

	for (i = 0; i < nitems(vatpit->channel); i++) {
		time_t bt_sec;
		uint64_t bt_frac;

		channel = &vatpit->channel[i];

		SNAPSHOT_VAR_OR_LEAVE(channel->mode, meta, ret, done);
		SNAPSHOT_VAR_OR_LEAVE(channel->initial, meta, ret, done);
		bt_sec = vatpit->det_timer_enabled ? 0 : channel->now_bt.sec;
		bt_frac = vatpit->det_timer_enabled ? 0 : channel->now_bt.frac;
		SNAPSHOT_VAR_OR_LEAVE(bt_sec, meta, ret, done);
		SNAPSHOT_VAR_OR_LEAVE(bt_frac, meta, ret, done);
		if (meta->op == VM_SNAPSHOT_RESTORE) {
			channel->now_bt.sec = bt_sec;
			channel->now_bt.frac = bt_frac;
		}
		SNAPSHOT_BUF_OR_LEAVE(channel->cr, sizeof(channel->cr),
			meta, ret, done);
		SNAPSHOT_BUF_OR_LEAVE(channel->ol, sizeof(channel->ol),
			meta, ret, done);
		SNAPSHOT_VAR_OR_LEAVE(channel->slatched, meta, ret, done);
		SNAPSHOT_VAR_OR_LEAVE(channel->status, meta, ret, done);
		SNAPSHOT_VAR_OR_LEAVE(channel->crbyte, meta, ret, done);
		if (!legacy_format)
			SNAPSHOT_VAR_OR_LEAVE(channel->olbyte, meta, ret, done);
		else if (meta->op == VM_SNAPSHOT_RESTORE)
			channel->olbyte = 0;
		SNAPSHOT_VAR_OR_LEAVE(channel->frbyte, meta, ret, done);
		bt_sec = vatpit->det_timer_enabled ? 0 : channel->callout_bt.sec;
		bt_frac = vatpit->det_timer_enabled ? 0 : channel->callout_bt.frac;
		SNAPSHOT_VAR_OR_LEAVE(bt_sec, meta, ret, done);
		SNAPSHOT_VAR_OR_LEAVE(bt_frac, meta, ret, done);
		if (meta->op == VM_SNAPSHOT_RESTORE) {
			channel->callout_bt.sec = bt_sec;
			channel->callout_bt.frac = bt_frac;
		}
		if (!legacy_format) {
			SNAPSHOT_VAR_OR_LEAVE(channel->det_now_tsc, meta, ret,
			    done);
			SNAPSHOT_VAR_OR_LEAVE(channel->det_tick_rem, meta, ret,
			    done);
		} else if (meta->op == VM_SNAPSHOT_RESTORE) {
			channel->det_now_tsc = 0;
			channel->det_tick_rem = 0;
		}
	}

	SNAPSHOT_VAR_OR_LEAVE(vatpit->det_timer_enabled, meta, ret, done);
	SNAPSHOT_VAR_OR_LEAVE(vatpit->det_vtsc, meta, ret, done);
	SNAPSHOT_VAR_OR_LEAVE(vatpit->det_timer_target, meta, ret, done);
	SNAPSHOT_VAR_OR_LEAVE(vatpit->det_timer_period_ticks, meta, ret,
	    done);
	SNAPSHOT_VAR_OR_LEAVE(vatpit->det_timer_target_ticks, meta, ret,
	    done);
	SNAPSHOT_VAR_OR_LEAVE(vatpit->det_timer_mode, meta, ret, done);
	if (meta->op == VM_SNAPSHOT_RESTORE && legacy_format) {
		for (i = 0; i < nitems(vatpit->channel); i++) {
			channel = &vatpit->channel[i];
			channel->det_now_tsc = vatpit->det_vtsc;
			channel->det_tick_rem =
			    vatpit_det_tick_rem(vatpit->det_vtsc);
		}
	}

done:
	return (ret);
}

int
vatpit_restore_time(struct vatpit *vatpit)
{
	struct channel *c;
	int i;

	VATPIT_LOCK(vatpit);
	for (i = 0; i < nitems(vatpit->channel); i++) {
		c = &vatpit->channel[i];
		callout_stop(&c->callout);
	}

	for (i = 0; i < nitems(vatpit->channel); i++) {
		c = &vatpit->channel[i];
		if (i != 0 || !pit_timer_running(c))
			continue;

		if (vatpit->det_timer_enabled) {
			if (vatpit->det_timer_target == 0)
				vatpit->det_timer_mode = c->mode;
			continue;
		}

		pit_timer_start_cntr0(vatpit);
	}
	VATPIT_UNLOCK(vatpit);

	return (0);
}
#endif
