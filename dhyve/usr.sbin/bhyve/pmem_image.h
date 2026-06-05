/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
 * All rights reserved.
 */

#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct vmctx;

struct pmem_image_mapping {
	const char	*config_path;
	const char	*devmem_name;
	int		segid;
	uint64_t	gpa;
	size_t		size;
	bool		present;
};

int	pmem_images_init(struct vmctx *ctx);
void	pmem_images_cleanup(void);
bool	pmem_image_is_present(void);
const struct pmem_image_mapping *pmem_base_image(void);
const struct pmem_image_mapping *pmem_test_image(void);
uint64_t pmem_images_max_gpa(void);
char	*pmem_append_memmap_cmdline(const char *cmdline);
