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

#ifndef _UART_BACKEND_DET_H_
#define _UART_BACKEND_DET_H_

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "mevent.h"

/*
 * Maximum size of the RX input queue (characters from controller).
 */
#define DET_UART_MAX_RX_QUEUE		4096

/*
 * Maximum size of the TX output buffer (for line buffering).
 */
#define DET_UART_MAX_TX_BUFFER		4096

/*
 * Opaque handle for deterministic UART state.
 */
struct det_uart_softc;

/*
 * Callback type for TX character notifications.
 * Called when the guest sends a character to the console.
 *
 * @param ch       Character sent
 * @param param    User-provided parameter
 */
typedef void (*det_uart_tx_callback_t)(uint8_t ch, void *param);

/*
 * Callback type for TX line notifications.
 * Called when the guest sends a complete line (newline received).
 *
 * @param line     Line buffer (null-terminated)
 * @param len      Line length (not including null)
 * @param param    User-provided parameter
 */
typedef void (*det_uart_line_callback_t)(const char *line, size_t len,
    void *param);

/*
 * Initialize deterministic UART state.
 *
 * @return Allocated and initialized state, or NULL on error
 */
struct det_uart_softc *det_uart_init(void);

/*
 * Clean up deterministic UART state.
 *
 * @param sc  State to clean up (can be NULL)
 */
void det_uart_cleanup(struct det_uart_softc *sc);

/*
 * Open the deterministic UART backend.
 *
 * @param sc     State from det_uart_init()
 * @param drain  RX drain callback (notifies when input available)
 * @param arg    Argument for drain callback
 * @return 0 on success, -1 on error
 */
int det_uart_open(struct det_uart_softc *sc,
    void (*drain)(int, enum ev_type, void *), void *arg);

/*
 * Check if deterministic UART is opened.
 *
 * @param sc  UART state
 * @return true if opened
 */
bool det_uart_is_opened(struct det_uart_softc *sc);

/*
 * Write a character to the deterministic UART (guest TX).
 * The character is logged and forwarded to the controller.
 *
 * @param sc  UART state
 * @param ch  Character to write
 * @return 1 on success, -1 on error
 */
int det_uart_write(struct det_uart_softc *sc, uint8_t ch);

/*
 * Read a character from the deterministic UART (guest RX).
 *
 * @param sc   UART state
 * @param ret  Output: character read (if available)
 * @return 1 if character available, 0 if no data, -1 on error
 */
int det_uart_read(struct det_uart_softc *sc, uint8_t *ret);

/*
 * Get the number of characters available in the RX queue.
 *
 * @param sc  UART state
 * @return Number of characters available
 */
size_t det_uart_rx_avail(struct det_uart_softc *sc);

/*
 * Inject a character into the RX queue.
 * The character will be available to the guest at the specified virtual time.
 *
 * @param sc        UART state
 * @param ch        Character to inject
 * @param vtime_ns  Virtual time (ns) when character should be available
 * @return 0 on success, -1 on error (queue full, etc.)
 */
int det_uart_inject_char(struct det_uart_softc *sc, uint8_t ch,
    uint64_t vtime_ns);

/*
 * Inject a string into the RX queue.
 * Characters will be available starting at the specified virtual time,
 * with a small delay between each character.
 *
 * @param sc            UART state
 * @param str           String to inject
 * @param len           String length
 * @param vtime_ns      Virtual time (ns) when first char should be available
 * @param char_delay_ns Delay between characters in nanoseconds
 * @return 0 on success, -1 on error
 */
int det_uart_inject_string(struct det_uart_softc *sc, const char *str,
    size_t len, uint64_t vtime_ns, uint64_t char_delay_ns);

/*
 * Set the TX character callback.
 *
 * @param sc     UART state
 * @param cb     Callback function (can be NULL to disable)
 * @param param  User-provided parameter for callback
 */
void det_uart_set_tx_callback(struct det_uart_softc *sc,
    det_uart_tx_callback_t cb, void *param);

/*
 * Set the TX line callback (for complete lines).
 *
 * @param sc     UART state
 * @param cb     Callback function (can be NULL to disable)
 * @param param  User-provided parameter for callback
 */
void det_uart_set_line_callback(struct det_uart_softc *sc,
    det_uart_line_callback_t cb, void *param);

/*
 * Get TX statistics.
 *
 * @param sc  UART state
 * @return Number of characters transmitted
 */
uint64_t det_uart_tx_count(struct det_uart_softc *sc);

/*
 * Get RX statistics.
 *
 * @param sc  UART state
 * @return Number of characters received by guest
 */
uint64_t det_uart_rx_count(struct det_uart_softc *sc);

/*
 * Snapshot/restore support.
 */
struct det_uart_snapshot {
	uint64_t	tx_count;
	uint64_t	rx_count;
	uint32_t	rx_queue_len;
	/* RX queue data follows */
};

int det_uart_snapshot_save(struct det_uart_softc *sc,
    struct det_uart_snapshot **snap, size_t *size);
int det_uart_snapshot_restore(struct det_uart_softc *sc,
    const struct det_uart_snapshot *snap, size_t size);

#endif /* _UART_BACKEND_DET_H_ */
