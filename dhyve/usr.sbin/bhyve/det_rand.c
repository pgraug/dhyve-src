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

#include <string.h>

#include "det_rand.h"

struct det_rand_state det_rand_global;

/*
 * Rotate left helper for xoshiro256**
 */
static inline uint64_t
rotl(const uint64_t x, int k)
{
	return (x << k) | (x >> (64 - k));
}

/*
 * SplitMix64 - used to seed xoshiro256** from a single 64-bit value.
 * This ensures we get a full 256-bit state from a single seed.
 */
static uint64_t
splitmix64(uint64_t *state)
{
	uint64_t z = (*state += 0x9e3779b97f4a7c15ULL);
	z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
	z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
	return z ^ (z >> 31);
}

/*
 * xoshiro256** next value
 */
static uint64_t
xoshiro256ss_next(uint64_t *s)
{
	const uint64_t result = rotl(s[1] * 5, 7) * 9;
	const uint64_t t = s[1] << 17;

	s[2] ^= s[0];
	s[3] ^= s[1];
	s[1] ^= s[2];
	s[0] ^= s[3];

	s[2] ^= t;

	s[3] = rotl(s[3], 45);

	return result;
}

void
det_rand_init(struct det_rand_state *drs, uint64_t seed)
{
	uint64_t sm_state = seed;

	/*
	 * Use SplitMix64 to expand the single seed into four 64-bit values.
	 */
	drs->s[0] = splitmix64(&sm_state);
	drs->s[1] = splitmix64(&sm_state);
	drs->s[2] = splitmix64(&sm_state);
	drs->s[3] = splitmix64(&sm_state);

	/*
	 * Ensure state is not all zeros (which would be a fixed point).
	 * With SplitMix64, this should never happen, but be safe.
	 */
	if (drs->s[0] == 0 && drs->s[1] == 0 &&
	    drs->s[2] == 0 && drs->s[3] == 0) {
		drs->s[0] = 1;
	}

	drs->call_count = 0;
	drs->initialized = true;
}

void
det_rand_reset(struct det_rand_state *drs)
{
	/*
	 * Note: This resets the call count but not the state.
	 * To fully reset, the caller should call det_rand_init again
	 * with the original seed, or use snapshot restore.
	 */
	drs->call_count = 0;
}

uint64_t
det_rand_u64(struct det_rand_state *drs)
{
	drs->call_count++;
	return xoshiro256ss_next(drs->s);
}

uint32_t
det_rand_u32(struct det_rand_state *drs)
{
	/*
	 * Use the upper 32 bits of a 64-bit value.
	 * xoshiro256** has good distribution in all bits.
	 */
	return (uint32_t)(det_rand_u64(drs) >> 32);
}

void
det_rand_bytes(struct det_rand_state *drs, void *buf, size_t len)
{
	uint8_t *p = buf;
	uint64_t val;
	size_t remaining = len;

	while (remaining >= 8) {
		val = det_rand_u64(drs);
		memcpy(p, &val, 8);
		p += 8;
		remaining -= 8;
	}

	if (remaining > 0) {
		val = det_rand_u64(drs);
		memcpy(p, &val, remaining);
	}
}

uint64_t
det_rand_get_call_count(struct det_rand_state *drs)
{
	return drs->call_count;
}

void
det_rand_snapshot_save(struct det_rand_state *drs,
    struct det_rand_snapshot *snap)
{
	snap->s[0] = drs->s[0];
	snap->s[1] = drs->s[1];
	snap->s[2] = drs->s[2];
	snap->s[3] = drs->s[3];
	snap->call_count = drs->call_count;
}

void
det_rand_snapshot_restore(struct det_rand_state *drs,
    const struct det_rand_snapshot *snap)
{
	drs->s[0] = snap->s[0];
	drs->s[1] = snap->s[1];
	drs->s[2] = snap->s[2];
	drs->s[3] = snap->s[3];
	drs->call_count = snap->call_count;
	drs->initialized = true;
}
