/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
 * All rights reserved.
 */

#include <sys/param.h>
#include <sys/mman.h>
#include <sys/stat.h>

#include <err.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <vmmapi.h>

#include "../../sys/dev/vmm/vmm_mem.h"
#include "config.h"
#include "debug.h"
#include "pmem_image.h"

#define	GB			(1024ULL * 1024 * 1024)
#define	PMEM_ALIGN		(128ULL * 1024 * 1024)
#define	PMEM_BASE_GPA		(64ULL * GB)
#define	PMEM_TEST_GPA		(80ULL * GB)

static struct pmem_image_mapping g_pmem_base = {
	.config_path = "pmem.base_image",
	.devmem_name = "pmem_base",
	.segid = VM_PMEM_BASE,
	.gpa = PMEM_BASE_GPA,
};

static struct pmem_image_mapping g_pmem_test = {
	.config_path = "pmem.test_image",
	.devmem_name = "pmem_test",
	.segid = VM_PMEM_TEST,
	.gpa = PMEM_TEST_GPA,
};

static struct pmem_image_mapping *const g_pmem_images[] = {
	&g_pmem_base,
	&g_pmem_test,
};

static int
pmem_image_load(struct vmctx *ctx, struct pmem_image_mapping *mapping)
{
	char *dst;
	const char *path;
	struct stat sb;
	ssize_t nread;
	size_t payload_size;
	size_t remaining;
	int fd, prot;

	path = get_config_value(mapping->config_path);
	if (path == NULL || path[0] == '\0')
		return (0);

	fd = open(path, O_RDONLY);
	if (fd < 0) {
		warn("%s: open(%s)", __func__, path);
		return (errno);
	}
	if (fstat(fd, &sb) != 0) {
		warn("%s: fstat(%s)", __func__, path);
		close(fd);
		return (errno);
	}
	if (sb.st_size <= 0 || (sb.st_size & PAGE_MASK) != 0) {
		warnx("%s: %s size %jd is not page aligned", __func__, path,
		    (intmax_t)sb.st_size);
		close(fd);
		return (EINVAL);
	}

	payload_size = sb.st_size;
	mapping->size = roundup2(payload_size, PMEM_ALIGN);
	dst = vm_create_devmem(ctx, mapping->segid, mapping->devmem_name,
	    mapping->size);
	if (dst == MAP_FAILED) {
		warn("%s: vm_create_devmem(%s)", __func__, mapping->devmem_name);
		close(fd);
		return (errno);
	}

	remaining = payload_size;
	while (remaining > 0) {
		nread = read(fd, dst + (payload_size - remaining), remaining);
		if (nread < 0) {
			warn("%s: read(%s)", __func__, path);
			close(fd);
			return (errno);
		}
		if (nread == 0) {
			warnx("%s: short read from %s", __func__, path);
			close(fd);
			return (EIO);
		}
		remaining -= nread;
	}
	if (mapping->size > payload_size)
		memset(dst + payload_size, 0, mapping->size - payload_size);
	close(fd);

	prot = PROT_READ | PROT_WRITE | PROT_EXEC;
	if (vm_mmap_memseg(ctx, mapping->gpa, mapping->segid, 0, mapping->size,
	    prot) != 0) {
		warn("%s: vm_mmap_memseg(%s)", __func__, mapping->devmem_name);
		return (errno);
	}
	if (mprotect(dst, mapping->size, PROT_READ) != 0) {
		warn("%s: mprotect(%s)", __func__, mapping->devmem_name);
		return (errno);
	}

	mapping->present = true;
	printf("pmem: mapped %s at GPA %#lx size %#zx\n", path,
	    mapping->gpa, mapping->size);
	return (0);
}

int
pmem_images_init(struct vmctx *ctx)
{
	int error;
	size_t i;

	for (i = 0; i < nitems(g_pmem_images); i++) {
		error = pmem_image_load(ctx, g_pmem_images[i]);
		if (error != 0)
			return (error);
	}
	return (0);
}

void
pmem_images_cleanup(void)
{
	size_t i;

	for (i = 0; i < nitems(g_pmem_images); i++) {
		g_pmem_images[i]->size = 0;
		g_pmem_images[i]->present = false;
	}
}

bool
pmem_image_is_present(void)
{
	return (g_pmem_base.present || g_pmem_test.present);
}

const struct pmem_image_mapping *
pmem_base_image(void)
{
	return (&g_pmem_base);
}

const struct pmem_image_mapping *
pmem_test_image(void)
{
	return (&g_pmem_test);
}

uint64_t
pmem_images_max_gpa(void)
{
	uint64_t max_gpa;
	size_t i;

	max_gpa = 0;
	for (i = 0; i < nitems(g_pmem_images); i++) {
		if (!g_pmem_images[i]->present)
			continue;
		max_gpa = MAX(max_gpa,
		    g_pmem_images[i]->gpa + g_pmem_images[i]->size);
	}
	return (max_gpa);
}

char *
pmem_append_memmap_cmdline(const char *cmdline)
{
	char *buf;
	int len, offset;
	const struct pmem_image_mapping *mapping;
	size_t i;

	len = (cmdline != NULL) ? strlen(cmdline) : 0;
	for (i = 0; i < nitems(g_pmem_images); i++) {
		mapping = g_pmem_images[i];
		if (!mapping->present)
			continue;
		len += snprintf(NULL, 0, " memmap=%zuK!0x%lx",
		    mapping->size / 1024, mapping->gpa);
	}
	buf = calloc(1, len + 1);
	if (buf == NULL)
		return (NULL);

	offset = 0;
	if (cmdline != NULL && cmdline[0] != '\0')
		offset = snprintf(buf, len + 1, "%s", cmdline);
	for (i = 0; i < nitems(g_pmem_images); i++) {
		mapping = g_pmem_images[i];
		if (!mapping->present)
			continue;
		offset += snprintf(buf + offset, len + 1 - offset,
		    "%smemmap=%zuK!0x%lx", offset > 0 ? " " : "",
		    mapping->size / 1024, mapping->gpa);
	}
	return (buf);
}
