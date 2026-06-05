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
#include <sys/param.h>

#include <machine/vmm.h>
#include <machine/vmm_instruction_emul.h>
#include <machine/vmm_snapshot.h>

#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <vmmapi.h>

#include "config.h"
#include "det_state.h"

#ifdef BHYVE_SNAPSHOT
#include "amd64/atkbdc.h"
#include "pci_emul.h"
#endif

#define	DET_STATE_VERSION	1
#define	DET_MEM_CHUNK		(1 << 20)

#define	DET_FNV_OFFSET_BASIS	0xcbf29ce484222325ULL
#define	DET_FNV_PRIME		0x100000001b3ULL

#define	DET_STATE_DEVICE_VERSION	1
#define	DET_STATE_DEVICE_KIND_KERNEL	1
#define	DET_STATE_DEVICE_KIND_USER	2
#define	DET_STATE_SNAPSHOT_BUFFER_SIZE	(40 * 1024 * 1024)

struct det_state_kern_info {
	const char *struct_name;
	enum snapshot_req req;
};

static const struct det_state_kern_info det_state_kernel_structs[] = {
	{ "vhpet", STRUCT_VHPET },
	{ "vm", STRUCT_VM },
	{ "vioapic", STRUCT_VIOAPIC },
	{ "vlapic", STRUCT_VLAPIC },
	{ "vmcx", STRUCT_VMCX },
	{ "vatpit", STRUCT_VATPIT },
	{ "vatpic", STRUCT_VATPIC },
	{ "vpmtmr", STRUCT_VPMTMR },
	{ "vrtc", STRUCT_VRTC },
};

static bool det_state_snapshot_optional_error(int error);

#ifdef BHYVE_SNAPSHOT
int	vm_pause_devices(void);
int	vm_resume_devices(void);
struct pci_devinst *pci_next(const struct pci_devinst *cursor);
int	pci_snapshot(struct vm_snapshot_meta *meta);
int	atkbdc_snapshot(struct vm_snapshot_meta *meta);
#endif

struct det_segment_snapshot {
	uint64_t	selector;
	struct seg_desc	desc;
};

struct det_table_snapshot {
	struct seg_desc	desc;
};

static const int det_scalar_regs[] = {
	VM_REG_GUEST_RAX,
	VM_REG_GUEST_RBX,
	VM_REG_GUEST_RCX,
	VM_REG_GUEST_RDX,
	VM_REG_GUEST_RSI,
	VM_REG_GUEST_RDI,
	VM_REG_GUEST_RBP,
	VM_REG_GUEST_RSP,
	VM_REG_GUEST_R8,
	VM_REG_GUEST_R9,
	VM_REG_GUEST_R10,
	VM_REG_GUEST_R11,
	VM_REG_GUEST_R12,
	VM_REG_GUEST_R13,
	VM_REG_GUEST_R14,
	VM_REG_GUEST_R15,
	VM_REG_GUEST_CR0,
	VM_REG_GUEST_CR2,
	VM_REG_GUEST_CR3,
	VM_REG_GUEST_CR4,
	VM_REG_GUEST_DR0,
	VM_REG_GUEST_DR1,
	VM_REG_GUEST_DR2,
	VM_REG_GUEST_DR3,
	VM_REG_GUEST_DR6,
	VM_REG_GUEST_DR7,
	VM_REG_GUEST_RIP,
	VM_REG_GUEST_RFLAGS,
	VM_REG_GUEST_EFER,
	VM_REG_GUEST_INTR_SHADOW,
	VM_REG_GUEST_FS_BASE,
	VM_REG_GUEST_GS_BASE,
	VM_REG_GUEST_KGS_BASE,
	VM_REG_GUEST_TPR,
};

static const int det_segment_regs[] = {
	VM_REG_GUEST_ES,
	VM_REG_GUEST_CS,
	VM_REG_GUEST_SS,
	VM_REG_GUEST_DS,
	VM_REG_GUEST_FS,
	VM_REG_GUEST_GS,
	VM_REG_GUEST_LDTR,
	VM_REG_GUEST_TR,
};

static const int det_table_regs[] = {
	VM_REG_GUEST_IDTR,
	VM_REG_GUEST_GDTR,
};

struct det_register_snapshot {
	uint32_t	version;
	uint32_t	scalar_count;
	uint32_t	segment_count;
	uint32_t	table_count;
	uint64_t	scalars[nitems(det_scalar_regs)];
	struct det_segment_snapshot segments[nitems(det_segment_regs)];
	struct det_table_snapshot tables[nitems(det_table_regs)];
};

struct det_state {
	bool		enabled;
	bool		captured;
	bool		device_capture_empty;
	int		manifest_fd;
	int		regs_fd;
	int		mem_fd;
	int		devices_fd;
	int		timers_fd;
	char		*timers_path;
	char		*manifest_path;
	char		*regs_path;
	char		*mem_path;
	char		*devices_path;
	char		device_diag[1024];
	uint64_t	last_regs_hash;
	uint64_t	last_mem_hash;
	uint64_t	last_devices_hash;
};

static struct det_state g_det_state = {
	.manifest_fd = -1,
	.regs_fd = -1,
	.mem_fd = -1,
	.devices_fd = -1,
	.timers_fd = -1,
};

static void
det_state_close_fd(int *fdp)
{

	if (*fdp >= 0) {
		close(*fdp);
		*fdp = -1;
	}
}

static void
det_state_reset(void)
{

	det_state_close_fd(&g_det_state.manifest_fd);
	det_state_close_fd(&g_det_state.regs_fd);
	det_state_close_fd(&g_det_state.mem_fd);
	det_state_close_fd(&g_det_state.devices_fd);
	det_state_close_fd(&g_det_state.timers_fd);
	free(g_det_state.timers_path);
	free(g_det_state.manifest_path);
	free(g_det_state.regs_path);
	free(g_det_state.mem_path);
	free(g_det_state.devices_path);
	bzero(&g_det_state, sizeof(g_det_state));
	g_det_state.manifest_fd = -1;
	g_det_state.regs_fd = -1;
	g_det_state.mem_fd = -1;
	g_det_state.devices_fd = -1;
	g_det_state.timers_fd = -1;
}

static int
det_state_open_output(const char *path)
{

	return (open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644));
}

static void
det_state_device_diag_reset(void)
{

	g_det_state.device_capture_empty = false;
	g_det_state.device_diag[0] = '\0';
}

static void
det_state_device_diag_append(const char *fmt, ...)
{
	va_list ap;
	size_t len;
	int n;

	len = strlen(g_det_state.device_diag);
	if (len >= sizeof(g_det_state.device_diag) - 1)
		return;

	va_start(ap, fmt);
	n = vsnprintf(g_det_state.device_diag + len,
	    sizeof(g_det_state.device_diag) - len, fmt, ap);
	va_end(ap);
	if (n < 0)
		g_det_state.device_diag[len] = '\0';
}

static int
det_state_write_all(int fd, const void *buf, size_t len)
{
	const uint8_t *p;
	ssize_t nwritten;

	p = buf;
	while (len > 0) {
		nwritten = write(fd, p, len);
		if (nwritten < 0) {
			if (errno == EINTR)
				continue;
			return (-1);
		}
		if (nwritten == 0) {
			errno = EIO;
			return (-1);
		}
		p += nwritten;
		len -= nwritten;
	}

	return (0);
}

static uint64_t
det_state_hash_update(uint64_t hash, const void *data, size_t len)
{
	const uint8_t *p;
	size_t i;

	p = data;
	for (i = 0; i < len; i++) {
		hash ^= p[i];
		hash *= DET_FNV_PRIME;
	}

	return (hash);
}

static const char *
det_state_basename(const char *path)
{
	const char *slash;

	slash = strrchr(path, '/');
	if (slash == NULL)
		return (path);
	return (slash + 1);
}

static int
det_state_capture_registers(struct vcpu *vcpu, uint64_t *hash_out,
    size_t *size_out)
{
	struct det_register_snapshot snap;
	struct seg_desc desc;
	uint64_t selector;
	int error;
	size_t i;

	bzero(&snap, sizeof(snap));
	snap.version = DET_STATE_VERSION;
	snap.scalar_count = nitems(det_scalar_regs);
	snap.segment_count = nitems(det_segment_regs);
	snap.table_count = nitems(det_table_regs);

	error = vm_get_register_set(vcpu, nitems(det_scalar_regs),
	    det_scalar_regs, snap.scalars);
	if (error != 0)
		return (error);

	for (i = 0; i < nitems(det_segment_regs); i++) {
		error = vm_get_register(vcpu, det_segment_regs[i], &selector);
		if (error != 0)
			return (error);
		error = vm_get_seg_desc(vcpu, det_segment_regs[i], &desc);
		if (error != 0)
			return (error);
		snap.segments[i].selector = selector;
		snap.segments[i].desc = desc;
	}

	for (i = 0; i < nitems(det_table_regs); i++) {
		error = vm_get_seg_desc(vcpu, det_table_regs[i], &desc);
		if (error != 0)
			return (error);
		snap.tables[i].desc = desc;
	}

	if (det_state_write_all(g_det_state.regs_fd, &snap, sizeof(snap)) != 0)
		return (-1);

	*hash_out = det_state_hash_update(DET_FNV_OFFSET_BASIS, &snap,
	    sizeof(snap));
	*size_out = sizeof(snap);
	return (0);
}

static int
	det_state_capture_memory(struct vmctx *ctx, uint64_t *hash_out,
    size_t *lowmem_size_out, vm_paddr_t *highmem_base_out,
    size_t *highmem_size_out, size_t *total_size_out)
{
	uint8_t *lowmem;
	uint8_t *highmem;
	vm_paddr_t highmem_base;
	size_t highmem_size, lowmem_size;
	uint64_t hash, header[2];

	lowmem_size = vm_get_lowmem_size(ctx);
	highmem_base = vm_get_highmem_base(ctx);
	highmem_size = vm_get_highmem_size(ctx);

	lowmem = NULL;
	highmem = NULL;
	if (lowmem_size > 0) {
		lowmem = vm_map_gpa(ctx, 0, lowmem_size);
		if (lowmem == NULL) {
			errno = EFAULT;
			return (-1);
		}
	}
	if (highmem_size > 0) {
		highmem = vm_map_gpa(ctx, highmem_base, highmem_size);
		if (highmem == NULL) {
			errno = EFAULT;
			return (-1);
		}
	}

	hash = DET_FNV_OFFSET_BASIS;
	if (lowmem_size > 0) {
		if (det_state_write_all(g_det_state.mem_fd, lowmem,
		    lowmem_size) != 0)
			return (-1);
		header[0] = 0;
		header[1] = lowmem_size;
		hash = det_state_hash_update(hash, header, sizeof(header));
		hash = det_state_hash_update(hash, lowmem, lowmem_size);
	}
	if (highmem_size > 0) {
		if (det_state_write_all(g_det_state.mem_fd, highmem,
		    highmem_size) != 0)
			return (-1);
		header[0] = highmem_base;
		header[1] = highmem_size;
		hash = det_state_hash_update(hash, header, sizeof(header));
		hash = det_state_hash_update(hash, highmem, highmem_size);
	}

	*hash_out = hash;
	*lowmem_size_out = lowmem_size;
	*highmem_base_out = highmem_base;
	*highmem_size_out = highmem_size;
	*total_size_out = lowmem_size + highmem_size;
	return (0);
}

static int
det_state_write_device_header(int fd, uint32_t count)
{
	uint32_t header[2];

	header[0] = DET_STATE_DEVICE_VERSION;
	header[1] = count;
	return (det_state_write_all(fd, header, sizeof(header)));
}

static bool
det_state_snapshot_optional_error(int error)
{

	return (error == ENOTTY || error == ENODEV || error == ENOTSUP ||
	    error == EOPNOTSUPP);
}

static int
det_state_write_device_entry(int fd, uint32_t kind, const char *name,
    uint64_t hash, uint64_t size)
{
	uint32_t meta[2];
	uint64_t payload[2];
	size_t name_len;

	name_len = strlen(name);
	if (name_len > UINT32_MAX) {
		errno = EOVERFLOW;
		return (-1);
	}

	meta[0] = kind;
	meta[1] = (uint32_t)name_len;
	payload[0] = hash;
	payload[1] = size;
	if (det_state_write_all(fd, meta, sizeof(meta)) != 0)
		return (-1);
	if (det_state_write_all(fd, payload, sizeof(payload)) != 0)
		return (-1);
	return (det_state_write_all(fd, name, name_len));
}

static int
det_state_normalize_vatpit_snapshot(struct vm_snapshot_meta *meta)
{
	size_t bintime_size, channel_state_size, legacy_size, current_size;
	size_t offset, size;
	bool legacy_format;
	int i;

	bintime_size = sizeof(time_t) + sizeof(uint64_t);
	legacy_size = bintime_size +
	    3 * (sizeof(int) + sizeof(uint16_t) + bintime_size + 2 + 2 +
	    sizeof(bool) + sizeof(uint8_t) + sizeof(int) * 2 + bintime_size) +
	    sizeof(bool) + sizeof(uint64_t) * 4 + sizeof(int);
	current_size = bintime_size +
	    3 * (sizeof(int) + sizeof(uint16_t) + bintime_size + 2 + 2 +
	    sizeof(bool) + sizeof(uint8_t) + sizeof(int) * 3 + bintime_size +
	    sizeof(uint64_t) * 2) + sizeof(bool) + sizeof(uint64_t) * 4 +
	    sizeof(int);
	size = vm_get_snapshot_size(meta);
	if (size == legacy_size)
		legacy_format = true;
	else if (size == current_size)
		legacy_format = false;
	else
		return (EINVAL);

	offset = bintime_size;

	for (i = 0; i < 3; i++) {
		channel_state_size = sizeof(int) + sizeof(uint16_t) +
		    bintime_size + 2 + 2 + sizeof(bool) + sizeof(uint8_t) +
		    sizeof(int) * (legacy_format ? 2 : 3) + bintime_size +
		    (legacy_format ? 0 : sizeof(uint64_t) * 2);
		if (offset + channel_state_size > size)
			return (EINVAL);

		offset += sizeof(int) + sizeof(uint16_t);
		memset(meta->buffer.buf_start + offset, 0, bintime_size);
		offset += bintime_size;

		offset += 2 + 2 + sizeof(bool) + sizeof(uint8_t) +
		    sizeof(int) * (legacy_format ? 2 : 3);
		memset(meta->buffer.buf_start + offset, 0, bintime_size);
		offset += bintime_size;
		if (!legacy_format)
			offset += sizeof(uint64_t) * 2;
	}

	return (0);
}

static int
det_state_normalize_vm_snapshot(struct vm_snapshot_meta *meta)
{
	uint64_t base_tsc, tsc;
	size_t offset, payload_size, record_size, size, tsc_offset;
	size_t i, vcpu_count;

	size = vm_get_snapshot_size(meta);
	record_size = sizeof(enum x2apic_state) + sizeof(uint64_t) +
	    sizeof(int) + sizeof(int) + sizeof(uint32_t) +
	    sizeof(uint64_t) + sizeof(struct vm_exit) + sizeof(uint64_t) +
	    sizeof(uint64_t);
	tsc_offset = sizeof(enum x2apic_state) + sizeof(uint64_t) +
	    sizeof(int) + sizeof(int) + sizeof(uint32_t) + sizeof(uint64_t) +
	    sizeof(struct vm_exit) + sizeof(uint64_t);

	if (size < sizeof(cpuset_t))
		return (EINVAL);
	payload_size = size - sizeof(cpuset_t);
	if (payload_size == 0)
		return (0);
	if (payload_size % record_size != 0)
		return (EINVAL);

	vcpu_count = payload_size / record_size;
	base_tsc = UINT64_MAX;
	for (i = 0; i < vcpu_count; i++) {
		offset = i * record_size + tsc_offset;
		memcpy(&tsc, meta->buffer.buf_start + offset, sizeof(tsc));
		if (tsc < base_tsc)
			base_tsc = tsc;
	}

	for (i = 0; i < vcpu_count; i++) {
		offset = i * record_size + tsc_offset;
		memcpy(&tsc, meta->buffer.buf_start + offset, sizeof(tsc));
		tsc -= base_tsc;
		memcpy(meta->buffer.buf_start + offset, &tsc, sizeof(tsc));
	}

	return (0);
}

static int
det_state_normalize_snapshot_meta(struct vm_snapshot_meta *meta)
{
	switch (meta->dev_req) {
	case STRUCT_VM:
		return (det_state_normalize_vm_snapshot(meta));
	case STRUCT_VATPIT:
		return (det_state_normalize_vatpit_snapshot(meta));
	default:
		return (0);
	}
}

static int
det_state_snapshot_hash_meta(struct vm_snapshot_meta *meta, uint64_t *hash_out,
    uint64_t *size_out)
{
	int error;
	size_t size;

	error = det_state_normalize_snapshot_meta(meta);
	if (error != 0)
		return (error);

	size = meta->buffer.buf_size - meta->buffer.buf_rem;
	*hash_out = det_state_hash_update(DET_FNV_OFFSET_BASIS,
	    meta->buffer.buf_start, size);
	*size_out = size;
	return (0);
}

static int
det_state_snapshot_kernel_struct(struct vmctx *ctx,
    const struct det_state_kern_info *info, struct vm_snapshot_meta *meta,
    uint64_t *hash_out, uint64_t *size_out)
{
	int error;

	memset(meta->buffer.buf_start, 0, meta->buffer.buf_size);
	meta->buffer.buf = meta->buffer.buf_start;
	meta->buffer.buf_rem = meta->buffer.buf_size;
	meta->dev_name = info->struct_name;
	meta->dev_req = info->req;

	error = vm_snapshot_req(ctx, meta);
	if (error != 0) {
		if (error == -1)
			return (errno);
		return (error);
	}

	return (det_state_snapshot_hash_meta(meta, hash_out, size_out));
}

#ifdef BHYVE_SNAPSHOT
static int
det_state_snapshot_user_device(const char *name, void *dev_data,
    int (*callback)(struct vm_snapshot_meta *), struct vm_snapshot_meta *meta,
    uint64_t *hash_out, uint64_t *size_out)
{
	int error;

	memset(meta->buffer.buf_start, 0, meta->buffer.buf_size);
	meta->buffer.buf = meta->buffer.buf_start;
	meta->buffer.buf_rem = meta->buffer.buf_size;
	meta->dev_name = name;
	meta->dev_data = dev_data;

	error = callback(meta);
	if (error != 0) {
		if (error == -1)
			return (errno);
		return (error);
	}

	return (det_state_snapshot_hash_meta(meta, hash_out, size_out));
}

static int
det_state_capture_devices(struct vmctx *ctx, uint64_t *hash_out,
    uint32_t *count_out)
{
	char *buffer;
	struct pci_devinst *pdi;
	uint32_t count;
	uint64_t entry_hash, entry_size, overall_hash;
	int error;
	size_t i;

	buffer = malloc(DET_STATE_SNAPSHOT_BUFFER_SIZE);
	if (buffer == NULL) {
		errno = ENOMEM;
		return (-1);
	}

	struct vm_snapshot_meta meta = {
		.dev_data = NULL,
		.dev_name = NULL,
		.dev_req = 0,
		.buffer = {
			.buf_start = (uint8_t *)buffer,
			.buf_size = DET_STATE_SNAPSHOT_BUFFER_SIZE,
			.buf = (uint8_t *)buffer,
			.buf_rem = DET_STATE_SNAPSHOT_BUFFER_SIZE,
		},
		.op = VM_SNAPSHOT_SAVE,
	};

	count = 0;
	det_state_device_diag_reset();

	if (det_state_write_device_header(g_det_state.devices_fd, 0) != 0) {
		free(buffer);
		return (-1);
	}

	overall_hash = DET_FNV_OFFSET_BASIS;
	for (i = 0; i < nitems(det_state_kernel_structs); i++) {
		error = det_state_snapshot_kernel_struct(ctx,
		    &det_state_kernel_structs[i], &meta, &entry_hash, &entry_size);
		if (det_state_snapshot_optional_error(error)) {
			det_state_device_diag_append("kern:%s=%d ",
			    det_state_kernel_structs[i].struct_name, error);
			continue;
		}
		if (error != 0) {
			free(buffer);
			return (error);
		}
		if (det_state_write_device_entry(g_det_state.devices_fd,
		    DET_STATE_DEVICE_KIND_KERNEL,
		    det_state_kernel_structs[i].struct_name, entry_hash,
		    entry_size) != 0) {
			free(buffer);
			return (-1);
		}
		count++;
		overall_hash = det_state_hash_update(overall_hash,
		    &det_state_kernel_structs[i].req,
		    sizeof(det_state_kernel_structs[i].req));
		overall_hash = det_state_hash_update(overall_hash, &entry_hash,
		    sizeof(entry_hash));
	}

	pdi = NULL;
	while ((pdi = pci_next(pdi)) != NULL) {
		error = det_state_snapshot_user_device(pdi->pi_name, pdi,
		    pci_snapshot, &meta, &entry_hash, &entry_size);
		if (det_state_snapshot_optional_error(error)) {
			det_state_device_diag_append("user:%s=%d ", pdi->pi_name,
			    error);
			continue;
		}
		if (error != 0) {
			free(buffer);
			return (error);
		}
		if (det_state_write_device_entry(g_det_state.devices_fd,
		    DET_STATE_DEVICE_KIND_USER, pdi->pi_name, entry_hash,
		    entry_size) != 0) {
			free(buffer);
			return (-1);
		}
		count++;
		overall_hash = det_state_hash_update(overall_hash, pdi->pi_name,
		    strlen(pdi->pi_name));
		overall_hash = det_state_hash_update(overall_hash, &entry_hash,
		    sizeof(entry_hash));
	}

	error = det_state_snapshot_user_device("atkbdc", NULL,
	    atkbdc_snapshot, &meta, &entry_hash, &entry_size);
	if (det_state_snapshot_optional_error(error)) {
		det_state_device_diag_append("user:atkbdc=%d ", error);
		goto done_devices;
	}
	if (error != 0) {
		free(buffer);
		return (error);
	}
	if (det_state_write_device_entry(g_det_state.devices_fd,
	    DET_STATE_DEVICE_KIND_USER, "atkbdc", entry_hash, entry_size) != 0) {
		free(buffer);
		return (-1);
	}
	overall_hash = det_state_hash_update(overall_hash, "atkbdc",
	    strlen("atkbdc"));
	overall_hash = det_state_hash_update(overall_hash, &entry_hash,
	    sizeof(entry_hash));
	count++;

done_devices:
	if (lseek(g_det_state.devices_fd, 0, SEEK_SET) < 0) {
		free(buffer);
		return (-1);
	}
	if (det_state_write_device_header(g_det_state.devices_fd, count) != 0) {
		free(buffer);
		return (-1);
	}
	if (lseek(g_det_state.devices_fd, 0, SEEK_END) < 0) {
		free(buffer);
		return (-1);
	}
	if (count == 0) {
		g_det_state.device_capture_empty = true;
		if (g_det_state.device_diag[0] == '\0') {
			det_state_device_diag_append("all device snapshots skipped");
		}
	}

	free(buffer);
	*hash_out = overall_hash;
	*count_out = count;
	return (0);
}
#else
static int
det_state_capture_devices(struct vmctx *ctx __unused, uint64_t *hash_out,
    uint32_t *count_out)
{
	char *buffer;
	uint32_t count;
	uint64_t entry_hash, entry_size, overall_hash;
	int error;
	size_t i;

	buffer = malloc(DET_STATE_SNAPSHOT_BUFFER_SIZE);
	if (buffer == NULL) {
		errno = ENOMEM;
		return (-1);
	}
	struct vm_snapshot_meta meta = {
		.dev_data = NULL,
		.dev_name = NULL,
		.dev_req = 0,
		.buffer = {
			.buf_start = (uint8_t *)buffer,
			.buf_size = DET_STATE_SNAPSHOT_BUFFER_SIZE,
			.buf = (uint8_t *)buffer,
			.buf_rem = DET_STATE_SNAPSHOT_BUFFER_SIZE,
		},
		.op = VM_SNAPSHOT_SAVE,
	};

	count = 0;
	det_state_device_diag_reset();

	if (det_state_write_device_header(g_det_state.devices_fd, 0) != 0) {
		free(buffer);
		return (-1);
	}

	overall_hash = DET_FNV_OFFSET_BASIS;
	for (i = 0; i < nitems(det_state_kernel_structs); i++) {
		error = det_state_snapshot_kernel_struct(ctx,
		    &det_state_kernel_structs[i], &meta, &entry_hash, &entry_size);
		if (det_state_snapshot_optional_error(error)) {
			det_state_device_diag_append("kern:%s=%d ",
			    det_state_kernel_structs[i].struct_name, error);
			continue;
		}
		if (error != 0) {
			free(buffer);
			return (error);
		}
		if (det_state_write_device_entry(g_det_state.devices_fd,
		    DET_STATE_DEVICE_KIND_KERNEL,
		    det_state_kernel_structs[i].struct_name, entry_hash,
		    entry_size) != 0) {
			free(buffer);
			return (-1);
		}
		count++;
		overall_hash = det_state_hash_update(overall_hash,
		    &det_state_kernel_structs[i].req,
		    sizeof(det_state_kernel_structs[i].req));
		overall_hash = det_state_hash_update(overall_hash, &entry_hash,
		    sizeof(entry_hash));
	}
	if (lseek(g_det_state.devices_fd, 0, SEEK_SET) < 0) {
		free(buffer);
		return (-1);
	}
	if (det_state_write_device_header(g_det_state.devices_fd, count) != 0) {
		free(buffer);
		return (-1);
	}
	if (lseek(g_det_state.devices_fd, 0, SEEK_END) < 0) {
		free(buffer);
		return (-1);
	}
	if (count == 0) {
		g_det_state.device_capture_empty = true;
		if (g_det_state.device_diag[0] == '\0') {
			det_state_device_diag_append(
			    "BHYVE_SNAPSHOT disabled in userspace or kernel");
		}
	}

	free(buffer);
	*hash_out = overall_hash;
	*count_out = count;
	return (0);
}
#endif

static int
det_state_write_manifest(uint64_t branch_count, uint64_t vtime_ns,
    uint64_t regs_hash, size_t regs_size, uint64_t mem_hash,
    size_t lowmem_size, vm_paddr_t highmem_base, size_t highmem_size,
    size_t total_mem_size, uint64_t devices_hash, size_t devices_size)
{
	char buf[1024];
	int len;

	len = snprintf(buf, sizeof(buf),
	    "{\n"
	    "  \"version\": %u,\n"
	    "  \"branch_count\": %ju,\n"
	    "  \"vtime_ns\": %ju,\n"
	    "  \"regs_hash\": %ju,\n"
	    "  \"mem_hash\": %ju,\n"
	    "  \"devices_hash\": %ju,\n"
	    "  \"registers_path\": \"%s\",\n"
	    "  \"registers_size\": %ju,\n"
	    "  \"memory_path\": \"%s\",\n"
	    "  \"memory_size\": %ju,\n"
	    "  \"devices_path\": \"%s\",\n"
	    "  \"devices_size\": %ju,\n"
	    "  \"lowmem_size\": %ju,\n"
	    "  \"highmem_base\": %ju,\n"
	    "  \"highmem_size\": %ju\n"
	    "}\n",
	    DET_STATE_VERSION,
	    (uintmax_t)branch_count,
	    (uintmax_t)vtime_ns,
	    (uintmax_t)regs_hash,
	    (uintmax_t)mem_hash,
	    (uintmax_t)devices_hash,
	    det_state_basename(g_det_state.regs_path),
	    (uintmax_t)regs_size,
	    det_state_basename(g_det_state.mem_path),
	    (uintmax_t)total_mem_size,
	    det_state_basename(g_det_state.devices_path),
	    (uintmax_t)devices_size,
	    (uintmax_t)lowmem_size,
	    (uintmax_t)highmem_base,
	    (uintmax_t)highmem_size);
	if (len < 0 || len >= (int)sizeof(buf)) {
		errno = EOVERFLOW;
		return (-1);
	}

	return (det_state_write_all(g_det_state.manifest_fd, buf, len));
}

int
	det_state_timers_fd(void)
{

	if (!g_det_state.enabled)
		return (-1);
	return (g_det_state.timers_fd);
}

int
	det_state_init(void)
{
	bool have_manifest, have_mem, have_regs;
	const char *path;

	if (g_det_state.enabled)
		return (0);

	have_manifest = false;
	have_regs = false;
	have_mem = false;
	bool have_devices = false;
	path = get_config_value("deterministic.state_manifest");
	if (path != NULL) {
		have_manifest = true;
		g_det_state.manifest_path = strdup(path);
		if (g_det_state.manifest_path == NULL) {
			errno = ENOMEM;
			det_state_reset();
			return (-1);
		}
	}
	path = get_config_value("deterministic.state_regs");
	if (path != NULL) {
		have_regs = true;
		g_det_state.regs_path = strdup(path);
		if (g_det_state.regs_path == NULL) {
			errno = ENOMEM;
			det_state_reset();
			return (-1);
		}
	}
	path = get_config_value("deterministic.state_mem");
	if (path != NULL) {
		have_mem = true;
		g_det_state.mem_path = strdup(path);
		if (g_det_state.mem_path == NULL) {
			errno = ENOMEM;
			det_state_reset();
			return (-1);
		}
	}
	path = get_config_value("deterministic.state_devices");
	if (path != NULL) {
		have_devices = true;
		g_det_state.devices_path = strdup(path);
		if (g_det_state.devices_path == NULL) {
			errno = ENOMEM;
			det_state_reset();
			return (-1);
		}
	}
	if (!have_manifest && !have_regs && !have_mem && !have_devices)
		return (0);
	if (!have_manifest || !have_regs || !have_mem || !have_devices) {
		errno = EINVAL;
		det_state_reset();
		return (-1);
	}

	g_det_state.manifest_fd = det_state_open_output(g_det_state.manifest_path);
	if (g_det_state.manifest_fd < 0) {
		det_state_reset();
		return (-1);
	}
	g_det_state.regs_fd = det_state_open_output(g_det_state.regs_path);
	if (g_det_state.regs_fd < 0) {
		det_state_reset();
		return (-1);
	}
	g_det_state.mem_fd = det_state_open_output(g_det_state.mem_path);
	if (g_det_state.mem_fd < 0) {
		det_state_reset();
		return (-1);
	}
	g_det_state.devices_fd = det_state_open_output(g_det_state.devices_path);
	if (g_det_state.devices_fd < 0) {
		det_state_reset();
		return (-1);
	}
	if (asprintf(&g_det_state.timers_path, "%s.timers",
	    g_det_state.manifest_path) < 0) {
		g_det_state.timers_path = NULL;
		det_state_reset();
		return (-1);
	}
	g_det_state.timers_fd = det_state_open_output(g_det_state.timers_path);
	if (g_det_state.timers_fd < 0) {
		det_state_reset();
		return (-1);
	}

	g_det_state.enabled = true;
	return (0);
}

void
det_state_cleanup(void)
{

	det_state_reset();
}

bool
det_state_enabled(void)
{

	return (g_det_state.enabled);
}

bool
det_state_device_capture_empty(void)
{

	return (g_det_state.device_capture_empty);
}

const char *
det_state_device_capture_diag(void)
{

	if (g_det_state.device_diag[0] == '\0')
		return (NULL);
	return (g_det_state.device_diag);
}

int
det_state_capture_final(struct vmctx *ctx, struct vcpu *vcpu,
    uint64_t branch_count, uint64_t vtime_ns, uint64_t *regs_hash,
    uint64_t *mem_hash, uint64_t *devices_hash)
{
	vm_paddr_t highmem_base;
	off_t devices_size;
	size_t highmem_size, lowmem_size, regs_size, total_mem_size;
	uint32_t devices_count;
	int error;

	if (!g_det_state.enabled)
		return (0);

	if (g_det_state.captured) {
		if (regs_hash != NULL)
			*regs_hash = g_det_state.last_regs_hash;
		if (mem_hash != NULL)
			*mem_hash = g_det_state.last_mem_hash;
		if (devices_hash != NULL)
			*devices_hash = g_det_state.last_devices_hash;
		return (0);
	}

	#ifdef BHYVE_SNAPSHOT
	error = vm_pause_devices();
	if (error != 0)
		return (error);
	#endif

	error = det_state_capture_registers(vcpu, &g_det_state.last_regs_hash,
	    &regs_size);
	if (error != 0)
		goto resume_devices;

	error = det_state_capture_memory(ctx, &g_det_state.last_mem_hash,
	    &lowmem_size, &highmem_base, &highmem_size, &total_mem_size);
	if (error != 0)
		goto resume_devices;

	#ifdef BHYVE_SNAPSHOT
	error = det_state_capture_devices(ctx, &g_det_state.last_devices_hash,
	    &devices_count);
	if (error != 0)
		goto resume_devices;

resume_devices:
	if (vm_resume_devices() != 0 && error == 0)
		error = -1;
	if (error != 0)
		return (error);
	#else
	error = det_state_capture_devices(ctx, &g_det_state.last_devices_hash,
	    &devices_count);
	if (error != 0)
		return (error);
	#endif
	devices_size = lseek(g_det_state.devices_fd, 0, SEEK_CUR);
	if (devices_size < 0)
		return (-1);

	error = det_state_write_manifest(branch_count, vtime_ns,
	    g_det_state.last_regs_hash, regs_size, g_det_state.last_mem_hash,
	    lowmem_size, highmem_base, highmem_size, total_mem_size,
	    g_det_state.last_devices_hash, (size_t)devices_size);
	if (error != 0)
		return (error);

	det_state_close_fd(&g_det_state.regs_fd);
	det_state_close_fd(&g_det_state.mem_fd);
	det_state_close_fd(&g_det_state.devices_fd);
	det_state_close_fd(&g_det_state.manifest_fd);
	g_det_state.captured = true;

	if (regs_hash != NULL)
		*regs_hash = g_det_state.last_regs_hash;
	if (mem_hash != NULL)
		*mem_hash = g_det_state.last_mem_hash;
	if (devices_hash != NULL)
		*devices_hash = g_det_state.last_devices_hash;
	return (0);
}
