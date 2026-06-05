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

#include <assert.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "dhyve_log.h"
#include "mevent.h"
#include "uart_backend_det.h"
#include "vtime.h"

/*
 * RX queue entry - character with scheduled delivery time.
 */
struct det_uart_rx_entry {
	uint8_t		ch;
	uint64_t	vtime_ns;
};

/*
 * Deterministic UART state.
 */
struct det_uart_softc {
	pthread_mutex_t		mtx;
	bool			opened;

	/* RX drain callback (notifies frontend when input available) */
	void			(*drain)(int, enum ev_type, void *);
	void			*drain_arg;

	/* RX queue (input from controller) */
	struct det_uart_rx_entry rx_queue[DET_UART_MAX_RX_QUEUE];
	size_t			rx_head;
	size_t			rx_tail;
	size_t			rx_count;

	/* TX line buffer (for line-at-a-time callback) */
	char			tx_linebuf[DET_UART_MAX_TX_BUFFER];
	size_t			tx_linelen;

	/* Statistics */
	uint64_t		tx_chars;
	uint64_t		rx_chars;

	/* Callbacks */
	det_uart_tx_callback_t	tx_cb;
	void			*tx_cb_param;
	det_uart_line_callback_t line_cb;
	void			*line_cb_param;

	/* Magic number for type checking */
	uint32_t		magic;
#define DET_UART_MAGIC		0x55415254	/* "UART" */
};

struct det_uart_softc *
det_uart_init(void)
{
	struct det_uart_softc *sc;

	sc = calloc(1, sizeof(struct det_uart_softc));
	if (sc == NULL)
		return (NULL);

	pthread_mutex_init(&sc->mtx, NULL);
	sc->magic = DET_UART_MAGIC;
	sc->opened = false;
	sc->rx_head = 0;
	sc->rx_tail = 0;
	sc->rx_count = 0;
	sc->tx_linelen = 0;
	sc->tx_chars = 0;
	sc->rx_chars = 0;

	return (sc);
}

void
det_uart_cleanup(struct det_uart_softc *sc)
{
	if (sc == NULL)
		return;

	assert(sc->magic == DET_UART_MAGIC);

	/* Flush any remaining buffered TX data */
	if (sc->tx_linelen > 0) {
		sc->tx_linebuf[sc->tx_linelen] = '\0';
		dhyve_log_det_uart_tx(sc->tx_linebuf);
		sc->tx_linelen = 0;
	}

	dhyve_log_det(DHYVE_LOG_IO, "det_uart: cleanup, tx=%lu rx=%lu",
	    (unsigned long)sc->tx_chars, (unsigned long)sc->rx_chars);

	pthread_mutex_destroy(&sc->mtx);
	sc->magic = 0;
	free(sc);
}

int
det_uart_open(struct det_uart_softc *sc,
    void (*drain)(int, enum ev_type, void *), void *arg)
{
	if (sc == NULL)
		return (-1);

	assert(sc->magic == DET_UART_MAGIC);

	pthread_mutex_lock(&sc->mtx);

	sc->drain = drain;
	sc->drain_arg = arg;
	sc->opened = true;

	dhyve_log_det(DHYVE_LOG_IO, "det_uart: opened deterministic console");

	pthread_mutex_unlock(&sc->mtx);

	return (0);
}

bool
det_uart_is_opened(struct det_uart_softc *sc)
{
	if (sc == NULL)
		return (false);

	assert(sc->magic == DET_UART_MAGIC);
	return (sc->opened);
}

int
det_uart_write(struct det_uart_softc *sc, uint8_t ch)
{
	if (sc == NULL || !sc->opened)
		return (-1);

	assert(sc->magic == DET_UART_MAGIC);

	pthread_mutex_lock(&sc->mtx);

	sc->tx_chars++;

	/* Call per-character callback if set */
	if (sc->tx_cb != NULL) {
		sc->tx_cb(ch, sc->tx_cb_param);
	}

	/*
	 * Buffer characters and log complete lines to avoid
	 * polluting the log with one entry per character.
	 */
	if (ch == '\n' || ch == '\r') {
		/* End of line - log the buffered line */
		if (sc->tx_linelen > 0) {
			sc->tx_linebuf[sc->tx_linelen] = '\0';
			dhyve_log_det_uart_tx(sc->tx_linebuf);
			if (sc->line_cb != NULL) {
				sc->line_cb(sc->tx_linebuf,
				    sc->tx_linelen,
				    sc->line_cb_param);
			}
			sc->tx_linelen = 0;
		}
	} else if (sc->tx_linelen < DET_UART_MAX_TX_BUFFER - 1) {
		/* Add to line buffer */
		sc->tx_linebuf[sc->tx_linelen++] = ch;
	} else {
		/* Buffer full - flush what we have */
		sc->tx_linebuf[sc->tx_linelen] = '\0';
		dhyve_log_det_uart_tx(sc->tx_linebuf);
		if (sc->line_cb != NULL) {
			sc->line_cb(sc->tx_linebuf, sc->tx_linelen,
			    sc->line_cb_param);
		}
		sc->tx_linelen = 0;
		/* Start new buffer with current char */
		sc->tx_linebuf[sc->tx_linelen++] = ch;
	}

	pthread_mutex_unlock(&sc->mtx);

	return (1);
}

int
det_uart_read(struct det_uart_softc *sc, uint8_t *ret)
{
	struct det_uart_rx_entry *entry;
	uint64_t now_ns;

	if (sc == NULL)
		return (-1);

	assert(sc->magic == DET_UART_MAGIC);

	pthread_mutex_lock(&sc->mtx);

	if (sc->rx_count == 0) {
		pthread_mutex_unlock(&sc->mtx);
		return (0);
	}

	entry = &sc->rx_queue[sc->rx_head];
	now_ns = VTIME_GET_NS();

	/* Check if the character's scheduled time has been reached */
	if (entry->vtime_ns > now_ns) {
		pthread_mutex_unlock(&sc->mtx);
		return (0);
	}

	/* Return the character */
	if (ret != NULL)
		*ret = entry->ch;

	/* Log the reception */
	if (entry->ch >= 0x20 && entry->ch < 0x7f) {
		dhyve_log_det(DHYVE_LOG_IO, "det_uart: RX '%c' (0x%02x)",
		    entry->ch, entry->ch);
	} else {
		dhyve_log_det(DHYVE_LOG_IO, "det_uart: RX 0x%02x", entry->ch);
	}

	/* Advance queue */
	sc->rx_head = (sc->rx_head + 1) % DET_UART_MAX_RX_QUEUE;
	sc->rx_count--;
	sc->rx_chars++;

	pthread_mutex_unlock(&sc->mtx);

	return (1);
}

size_t
det_uart_rx_avail(struct det_uart_softc *sc)
{
	size_t avail = 0;
	uint64_t now_ns;

	if (sc == NULL)
		return (0);

	assert(sc->magic == DET_UART_MAGIC);

	pthread_mutex_lock(&sc->mtx);

	now_ns = VTIME_GET_NS();

	/* Count characters that are ready (vtime <= now) */
	for (size_t i = 0; i < sc->rx_count; i++) {
		size_t idx = (sc->rx_head + i) % DET_UART_MAX_RX_QUEUE;
		if (sc->rx_queue[idx].vtime_ns <= now_ns)
			avail++;
		else
			break;	/* Queue is ordered by time */
	}

	pthread_mutex_unlock(&sc->mtx);

	return (avail);
}

int
det_uart_inject_char(struct det_uart_softc *sc, uint8_t ch,
    uint64_t vtime_ns)
{
	struct det_uart_rx_entry *entry;

	if (sc == NULL)
		return (-1);

	assert(sc->magic == DET_UART_MAGIC);

	pthread_mutex_lock(&sc->mtx);

	/* Check if queue is full */
	if (sc->rx_count >= DET_UART_MAX_RX_QUEUE) {
		pthread_mutex_unlock(&sc->mtx);
		return (-1);
	}

	/* Add to queue */
	entry = &sc->rx_queue[sc->rx_tail];
	entry->ch = ch;
	entry->vtime_ns = vtime_ns;

	sc->rx_tail = (sc->rx_tail + 1) % DET_UART_MAX_RX_QUEUE;
	sc->rx_count++;

	if (ch >= 0x20 && ch < 0x7f) {
		dhyve_log_det(DHYVE_LOG_IO,
		    "det_uart: injected '%c' (0x%02x) at vtime=%lu ns",
		    ch, ch, (unsigned long)vtime_ns);
	} else {
		dhyve_log_det(DHYVE_LOG_IO,
		    "det_uart: injected 0x%02x at vtime=%lu ns",
		    ch, (unsigned long)vtime_ns);
	}

	pthread_mutex_unlock(&sc->mtx);

	return (0);
}

int
det_uart_inject_string(struct det_uart_softc *sc, const char *str,
    size_t len, uint64_t vtime_ns, uint64_t char_delay_ns)
{
	uint64_t t;
	int ret;

	if (sc == NULL || str == NULL)
		return (-1);

	t = vtime_ns;
	for (size_t i = 0; i < len; i++) {
		ret = det_uart_inject_char(sc, (uint8_t)str[i], t);
		if (ret != 0)
			return (ret);
		t += char_delay_ns;
	}

	return (0);
}

void
det_uart_set_tx_callback(struct det_uart_softc *sc,
    det_uart_tx_callback_t cb, void *param)
{
	if (sc == NULL)
		return;

	assert(sc->magic == DET_UART_MAGIC);

	pthread_mutex_lock(&sc->mtx);
	sc->tx_cb = cb;
	sc->tx_cb_param = param;
	pthread_mutex_unlock(&sc->mtx);
}

void
det_uart_set_line_callback(struct det_uart_softc *sc,
    det_uart_line_callback_t cb, void *param)
{
	if (sc == NULL)
		return;

	assert(sc->magic == DET_UART_MAGIC);

	pthread_mutex_lock(&sc->mtx);
	sc->line_cb = cb;
	sc->line_cb_param = param;
	pthread_mutex_unlock(&sc->mtx);
}

uint64_t
det_uart_tx_count(struct det_uart_softc *sc)
{
	if (sc == NULL)
		return (0);

	assert(sc->magic == DET_UART_MAGIC);
	return (sc->tx_chars);
}

uint64_t
det_uart_rx_count(struct det_uart_softc *sc)
{
	if (sc == NULL)
		return (0);

	assert(sc->magic == DET_UART_MAGIC);
	return (sc->rx_chars);
}

int
det_uart_snapshot_save(struct det_uart_softc *sc,
    struct det_uart_snapshot **snap, size_t *size)
{
	struct det_uart_snapshot *s;
	size_t total_size;
	uint8_t *p;

	if (sc == NULL || snap == NULL || size == NULL)
		return (-1);

	assert(sc->magic == DET_UART_MAGIC);

	pthread_mutex_lock(&sc->mtx);

	/* Calculate size */
	total_size = sizeof(struct det_uart_snapshot) +
	    sc->rx_count * sizeof(struct det_uart_rx_entry);

	s = malloc(total_size);
	if (s == NULL) {
		pthread_mutex_unlock(&sc->mtx);
		return (-1);
	}

	s->tx_count = sc->tx_chars;
	s->rx_count = sc->rx_chars;
	s->rx_queue_len = (uint32_t)sc->rx_count;

	/* Copy queued entries */
	p = (uint8_t *)(s + 1);
	for (size_t i = 0; i < sc->rx_count; i++) {
		size_t idx = (sc->rx_head + i) % DET_UART_MAX_RX_QUEUE;
		memcpy(p, &sc->rx_queue[idx], sizeof(struct det_uart_rx_entry));
		p += sizeof(struct det_uart_rx_entry);
	}

	pthread_mutex_unlock(&sc->mtx);

	*snap = s;
	*size = total_size;

	return (0);
}

int
det_uart_snapshot_restore(struct det_uart_softc *sc,
    const struct det_uart_snapshot *snap, size_t size)
{
	const uint8_t *p;
	size_t expected_size;

	if (sc == NULL || snap == NULL)
		return (-1);

	assert(sc->magic == DET_UART_MAGIC);

	/* Validate size */
	expected_size = sizeof(struct det_uart_snapshot) +
	    snap->rx_queue_len * sizeof(struct det_uart_rx_entry);
	if (size < expected_size)
		return (-1);

	if (snap->rx_queue_len > DET_UART_MAX_RX_QUEUE)
		return (-1);

	pthread_mutex_lock(&sc->mtx);

	/* Restore state */
	sc->tx_chars = snap->tx_count;
	sc->rx_chars = snap->rx_count;
	sc->rx_head = 0;
	sc->rx_tail = snap->rx_queue_len;
	sc->rx_count = snap->rx_queue_len;
	sc->tx_linelen = 0;

	/* Restore queued entries */
	p = (const uint8_t *)(snap + 1);
	for (uint32_t i = 0; i < snap->rx_queue_len; i++) {
		memcpy(&sc->rx_queue[i], p, sizeof(struct det_uart_rx_entry));
		p += sizeof(struct det_uart_rx_entry);
	}

	dhyve_log_det(DHYVE_LOG_IO,
	    "det_uart: restored snapshot, tx=%lu rx=%lu queue=%u",
	    (unsigned long)sc->tx_chars, (unsigned long)sc->rx_chars,
	    snap->rx_queue_len);

	pthread_mutex_unlock(&sc->mtx);

	return (0);
}
