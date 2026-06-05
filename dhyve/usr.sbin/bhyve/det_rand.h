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

#ifndef _DET_RAND_H_
#define _DET_RAND_H_

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct det_rand_state {
	uint64_t s[4];		/* xoshiro256** state */
	uint64_t call_count;	/* Number of random values generated */
	bool initialized;	/* State has been initialized */
};

/*
 * Initialize the deterministic RNG with a seed.
 *
 * @param drs   RNG state to initialize
 * @param seed  Seed value (will be expanded to fill state)
 */
void det_rand_init(struct det_rand_state *drs, uint64_t seed);

/*
 * Reset the RNG to its initial state with the same seed.
 * This is equivalent to calling det_rand_init again with the original seed.
 *
 * @param drs  RNG state to reset
 */
void det_rand_reset(struct det_rand_state *drs);

/*
 * Generate a random 64-bit value.
 *
 * @param drs  RNG state
 * @return Random 64-bit value
 */
uint64_t det_rand_u64(struct det_rand_state *drs);

/*
 * Generate a random 32-bit value.
 *
 * @param drs  RNG state
 * @return Random 32-bit value
 */
uint32_t det_rand_u32(struct det_rand_state *drs);

/*
 * Fill a buffer with random bytes.
 *
 * @param drs  RNG state
 * @param buf  Buffer to fill
 * @param len  Number of bytes to generate
 */
void det_rand_bytes(struct det_rand_state *drs, void *buf, size_t len);

/*
 * Get the number of random values generated.
 *
 * @param drs  RNG state
 * @return Number of 64-bit values generated
 */
uint64_t det_rand_get_call_count(struct det_rand_state *drs);

/*
 * Snapshot/restore support
 */
struct det_rand_snapshot {
	uint64_t s[4];
	uint64_t call_count;
};

void det_rand_snapshot_save(struct det_rand_state *drs,
    struct det_rand_snapshot *snap);
void det_rand_snapshot_restore(struct det_rand_state *drs,
    const struct det_rand_snapshot *snap);

/*
 * Global deterministic RNG state.
 * In deterministic mode, this is the single source of randomness.
 */
extern struct det_rand_state det_rand_global;

/*
 * Convenience macros for accessing global state.
 */
#define DET_RAND_U64()		det_rand_u64(&det_rand_global)
#define DET_RAND_U32()		det_rand_u32(&det_rand_global)
#define DET_RAND_BYTES(buf, len) det_rand_bytes(&det_rand_global, (buf), (len))

#endif /* _DET_RAND_H_ */
