/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
 * All rights reserved.
 *
 * Linux direct kernel loader for bhyve.
 * Loads a bzImage into guest memory following the Linux x86 boot protocol,
 * sets up boot_params and CPU state for 32-bit protected mode entry.
 *
 * Reference: Documentation/arch/x86/boot.rst in the Linux kernel source.
 */

#include <sys/types.h>
#include <sys/stat.h>

#include <machine/vmm.h>
#include <machine/specialreg.h>

#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <vmmapi.h>

#include "bhyverun.h"
#include "config.h"
#include "debug.h"
#include "linux_loader.h"
#include "pmem_image.h"

#define	GB			(1024ULL * 1024 * 1024)

/*
 * GDT entries for Linux 32-bit protected mode boot.
 * Layout: NULL, code (sel 0x10), data (sel 0x18), TSS (sel 0x20).
 *
 * Linux boot protocol requires: CS=0x10 (code), DS/ES/SS=0x18 (data).
 * Note: Linux expects the code segment at GDT index 2 (selector 0x10)
 * and data at index 3 (selector 0x18), matching its boot protocol spec.
 */
#define	LINUX_GDT_NULL_SEL	0
#define	LINUX_GDT_CODE_SEL	2	/* selector 0x10 */
#define	LINUX_GDT_DATA_SEL	3	/* selector 0x18 */
#define	LINUX_GDT_TSS_SEL	4	/* selector 0x20 */
#define	LINUX_GDT_ENTRIES	5

/*
 * Flat 32-bit code segment: base=0, limit=4GB, 32-bit, present, code r/x,
 * accessed.  The Accessed bit must be set for VMCS guest state validation
 * (Intel SDM 26.3.1.2).
 * Raw descriptor: 0x00CF9B000000FFFF
 */
#define	LINUX_GDT_CODE_DESC	0x00CF9B000000FFFFULL

/*
 * Flat 32-bit data segment: base=0, limit=4GB, 32-bit, present, data r/w,
 * accessed.  The Accessed bit must be set for VMCS guest state validation
 * (Intel SDM 26.3.1.2).
 * Raw descriptor: 0x00CF93000000FFFF
 */
#define	LINUX_GDT_DATA_DESC	0x00CF93000000FFFFULL

/*
 * TSS descriptor: base=0, limit=103, present, 386 TSS (busy).
 * Raw descriptor: 0x0000890000000067
 */
#define	LINUX_GDT_TSS_DESC	0x0000890000000067ULL

/* desc_access bits matching FreeBSD VMM API */
#define	LDESC_PRESENT		0x00000080
#define	LDESC_DEF32		0x00004000
#define	LDESC_GRAN		0x00008000
#define	LDESC_UNUSABLE		0x00010000
#define	LSDT_MEMERA		0x1B	/* code, execute/read, accessed */
#define	LSDT_MEMRWA		0x13	/* data, read/write, accessed */
#define	LSDT_SYS386BSY		0x0B	/* 386 TSS, busy */

static int
linux_setup_gdt_and_regs(struct vmctx *ctx, struct vcpu *vcpu,
    uint32_t entry_rip)
{
	uint64_t *gdt;
	uint64_t cr0, rflags, zero;
	uint32_t desc_access, desc_limit;
	uint16_t gsel;
	int error, tmp;

	zero = 0;

	/* Enable unrestricted guest for 32-bit mode. */
	error = vm_get_capability(vcpu, VM_CAP_UNRESTRICTED_GUEST, &tmp);
	if (error != 0) {
		EPRINTLN("linux_loader: unrestricted guest not supported");
		return (error);
	}
	error = vm_set_capability(vcpu, VM_CAP_UNRESTRICTED_GUEST, 1);
	if (error != 0) {
		EPRINTLN("linux_loader: failed to enable unrestricted guest");
		return (error);
	}

	/*
	 * Set up control registers for 32-bit protected mode.
	 * CR0: PE (protected mode) + NE (numeric error).
	 * CR2, CR3, CR4: zero.
	 * EFER: zero (no IA-32e / long mode).
	 */
	cr0 = CR0_PE | CR0_NE;
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_CR0, cr0)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_CR2, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_CR3, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_CR4, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_EFER, zero)) != 0)
		return (error);

	/* Debug registers: power-on defaults. */
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_DR6,
	    0xffff0ff0)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_DR7, 0x400)) != 0)
		return (error);

	/* Clear interruptibility state. */
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_INTR_SHADOW,
	    zero)) != 0)
		return (error);

	/* Write GDT entries into guest memory. */
	gdt = vm_map_gpa(ctx, LINUX_GDT_GPA,
	    LINUX_GDT_ENTRIES * sizeof(uint64_t));
	if (gdt == NULL) {
		EPRINTLN("linux_loader: failed to map GDT at 0x%x",
		    LINUX_GDT_GPA);
		return (EFAULT);
	}
	memset(gdt, 0, LINUX_GDT_ENTRIES * sizeof(uint64_t));
	gdt[LINUX_GDT_NULL_SEL] = 0;
	gdt[1] = 0;	/* reserved / padding */
	gdt[LINUX_GDT_CODE_SEL] = LINUX_GDT_CODE_DESC;
	gdt[LINUX_GDT_DATA_SEL] = LINUX_GDT_DATA_DESC;
	gdt[LINUX_GDT_TSS_SEL] = LINUX_GDT_TSS_DESC;

	/* Set GDTR. */
	error = vm_set_desc(vcpu, VM_REG_GUEST_GDTR, LINUX_GDT_GPA,
	    LINUX_GDT_ENTRIES * sizeof(uint64_t) - 1, 0);
	if (error != 0)
		return (error);

	/* Set IDTR: base=0, limit=0xFFFF (no IDT loaded yet). */
	error = vm_set_desc(vcpu, VM_REG_GUEST_IDTR, 0, 0xffff, 0);
	if (error != 0)
		return (error);

	/* RFLAGS: only reserved bit 1 set. */
	rflags = 0x2;
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RFLAGS, rflags)) != 0)
		return (error);

	/*
	 * Set segment descriptors.
	 * CS: flat 32-bit code, execute/read.
	 */
	desc_limit = 0xFFFFFFFF;
	desc_access = LDESC_GRAN | LDESC_DEF32 | LDESC_PRESENT | LSDT_MEMERA;
	if ((error = vm_set_desc(vcpu, VM_REG_GUEST_CS,
	    0, desc_limit, desc_access)) != 0)
		return (error);

	/* DS, ES, FS, GS, SS: flat 32-bit data, read/write. */
	desc_access = LDESC_GRAN | LDESC_DEF32 | LDESC_PRESENT | LSDT_MEMRWA;
	if ((error = vm_set_desc(vcpu, VM_REG_GUEST_DS,
	    0, desc_limit, desc_access)) != 0)
		return (error);
	if ((error = vm_set_desc(vcpu, VM_REG_GUEST_ES,
	    0, desc_limit, desc_access)) != 0)
		return (error);
	if ((error = vm_set_desc(vcpu, VM_REG_GUEST_FS,
	    0, desc_limit, desc_access)) != 0)
		return (error);
	if ((error = vm_set_desc(vcpu, VM_REG_GUEST_GS,
	    0, desc_limit, desc_access)) != 0)
		return (error);
	if ((error = vm_set_desc(vcpu, VM_REG_GUEST_SS,
	    0, desc_limit, desc_access)) != 0)
		return (error);

	/* TR: 386 TSS busy, base=0, limit=103. */
	desc_access = LDESC_PRESENT | LSDT_SYS386BSY;
	if ((error = vm_set_desc(vcpu, VM_REG_GUEST_TR,
	    0, 103, desc_access)) != 0)
		return (error);

	/* LDTR: present, LDT type, base=0, limit=0xFFFF. */
	if ((error = vm_set_desc(vcpu, VM_REG_GUEST_LDTR,
	    0, 0xffff, 0x00000082)) != 0)
		return (error);

	/*
	 * Set segment selectors.
	 * Linux boot protocol: CS = 0x10, DS/ES/SS = 0x18.
	 */
	gsel = LINUX_GDT_CODE_SEL << 3;	/* 0x10 */
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_CS, gsel)) != 0)
		return (error);

	gsel = LINUX_GDT_DATA_SEL << 3;	/* 0x18 */
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_DS, gsel)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_ES, gsel)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_FS, gsel)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_GS, gsel)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_SS, gsel)) != 0)
		return (error);

	gsel = LINUX_GDT_TSS_SEL << 3;		/* 0x20 */
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_TR, gsel)) != 0)
		return (error);

	/* LDTR: null selector. */
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_LDTR, 0)) != 0)
		return (error);

	/* Entry point. */
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RIP, entry_rip)) != 0)
		return (error);

	/*
	 * General purpose registers.
	 * RSI = boot_params address (Linux boot protocol).
	 * All others zeroed.
	 */
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RAX, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RBX, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RCX, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RDX, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RSI,
	    LINUX_BOOT_PARAMS_GPA)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RDI, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RBP, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_RSP, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_R8, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_R9, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_R10, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_R11, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_R12, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_R13, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_R14, zero)) != 0)
		return (error);
	if ((error = vm_set_register(vcpu, VM_REG_GUEST_R15, zero)) != 0)
		return (error);

	return (0);
}

static int
linux_setup_e820(struct linux_boot_params *bp, struct vmctx *ctx)
{
	const struct pmem_image_mapping *mapping;
	uint64_t lowmem, highmem;
	size_t j;
	int i;

	lowmem = vm_get_lowmem_size(ctx);
	highmem = vm_get_highmem_size(ctx);
	i = 0;

	/*
	 * E820 memory map:
	 *   [0, 0xA0000)          - usable RAM (below VGA)
	 *   [0xA0000, 0x100000)   - reserved (VGA + ROM)
	 *   [0x100000, lowmem)    - usable RAM (above 1MB)
	 *   [4GB, 4GB+highmem)    - usable RAM (above 4GB, if any)
	 */
	bp->e820_table[i].addr = 0;
	bp->e820_table[i].size = 0xA0000;
	bp->e820_table[i].type = LINUX_E820_RAM;
	i++;

	bp->e820_table[i].addr = 0xA0000;
	bp->e820_table[i].size = 0x100000 - 0xA0000;
	bp->e820_table[i].type = LINUX_E820_RESERVED;
	i++;

	if (lowmem > 0x100000) {
		bp->e820_table[i].addr = 0x100000;
		bp->e820_table[i].size = lowmem - 0x100000;
		bp->e820_table[i].type = LINUX_E820_RAM;
		i++;
	}

	if (highmem > 0) {
		bp->e820_table[i].addr = 0x100000000ULL;
		bp->e820_table[i].size = highmem;
		bp->e820_table[i].type = LINUX_E820_RAM;
		i++;
	}

	for (j = 0; j < 2; j++) {
		mapping = j == 0 ? pmem_base_image() : pmem_test_image();
		if (!mapping->present)
			continue;
		bp->e820_table[i].addr = mapping->gpa;
		bp->e820_table[i].size = mapping->size;
		bp->e820_table[i].type = LINUX_E820_RESERVED;
		i++;
	}

	bp->e820_entries = i;

	return (0);
}

/*
 * Is the guest booting via Linux direct kernel loading?
 */
bool
linux_boot(void)
{

	return (get_config_value("linux.kernel") != NULL);
}

int
load_linux_kernel(struct vmctx *ctx, struct vcpu *vcpu,
    const char *kernel_path, const char *initrd_path,
    const char *cmdline)
{
	struct linux_setup_header hdr;
	struct linux_boot_params *bp;
	int fd, error;
	struct stat sb;
	uint8_t *setup_buf;
	size_t setup_size, kernel_size;
	uint32_t setup_sects;
	void *kernel_dest;
	ssize_t nread;

	fd = -1;
	setup_buf = NULL;
	error = 0;

	/*
	 * Open and validate the bzImage file.
	 */
	fd = open(kernel_path, O_RDONLY);
	if (fd < 0) {
		EPRINTLN("linux_loader: cannot open kernel '%s': %s",
		    kernel_path, strerror(errno));
		return (errno);
	}

	if (fstat(fd, &sb) < 0) {
		error = errno;
		EPRINTLN("linux_loader: fstat failed: %s", strerror(error));
		goto done;
	}

	/*
	 * Read the setup header from offset 0x1F1 in the first sector
	 * and setup code.
	 */
	if (lseek(fd, 0x1F1, SEEK_SET) != 0x1F1) {
		error = EIO;
		EPRINTLN("linux_loader: lseek to setup header failed");
		goto done;
	}

	nread = read(fd, &hdr, sizeof(hdr));
	if (nread != sizeof(hdr)) {
		error = EIO;
		EPRINTLN("linux_loader: failed to read setup header");
		goto done;
	}

	/* Validate boot_flag and header magic. */
	if (hdr.boot_flag != LINUX_BOOT_FLAG) {
		error = EINVAL;
		EPRINTLN("linux_loader: invalid boot_flag 0x%x (expected 0x%x)",
		    hdr.boot_flag, LINUX_BOOT_FLAG);
		goto done;
	}

	if (hdr.header != LINUX_HDRS_MAGIC) {
		error = EINVAL;
		EPRINTLN("linux_loader: invalid header magic 0x%x "
		    "(expected 0x%x)", hdr.header, LINUX_HDRS_MAGIC);
		goto done;
	}

	if (hdr.version < 0x0200) {
		error = EINVAL;
		EPRINTLN("linux_loader: boot protocol version 0x%x too old "
		    "(need >= 0x0200)", hdr.version);
		goto done;
	}

	if (!(hdr.loadflags & LINUX_LOADFLAG_LOADED_HIGH)) {
		error = EINVAL;
		EPRINTLN("linux_loader: kernel does not support loading high");
		goto done;
	}

	printf("linux_loader: boot protocol version 0x%04x\n", hdr.version);
	printf("linux_loader: code32_start = 0x%08x\n", hdr.code32_start);

	/*
	 * Calculate sizes.
	 * setup_sects may be 0, meaning 4 sectors of setup code.
	 */
	setup_sects = hdr.setup_sects;
	if (setup_sects == 0)
		setup_sects = 4;

	/* Setup region: boot sector (512) + setup_sects * 512 */
	setup_size = (setup_sects + 1) * 512;

	/* Kernel = everything after the setup region. */
	kernel_size = sb.st_size - setup_size;

	printf("linux_loader: setup_sects = %u, setup_size = %zu, "
	    "kernel_size = %zu\n", setup_sects, setup_size, kernel_size);

	/*
	 * Read the entire setup region (contains the real-mode code and
	 * the setup header we'll copy into boot_params).
	 */
	setup_buf = malloc(setup_size);
	if (setup_buf == NULL) {
		error = ENOMEM;
		goto done;
	}

	if (lseek(fd, 0, SEEK_SET) != 0) {
		error = EIO;
		goto done;
	}

	nread = read(fd, setup_buf, setup_size);
	if ((size_t)nread != setup_size) {
		error = EIO;
		EPRINTLN("linux_loader: failed to read setup region");
		goto done;
	}

	/*
	 * Load the protected-mode kernel code into guest memory at 1MB.
	 */
	kernel_dest = vm_map_gpa(ctx, LINUX_KERNEL_GPA, kernel_size);
	if (kernel_dest == NULL) {
		error = EFAULT;
		EPRINTLN("linux_loader: cannot map guest memory at 0x%x "
		    "for %zu bytes", LINUX_KERNEL_GPA, kernel_size);
		goto done;
	}

	nread = read(fd, kernel_dest, kernel_size);
	if ((size_t)nread != kernel_size) {
		error = EIO;
		EPRINTLN("linux_loader: failed to read kernel (got %zd, "
		    "expected %zu)", nread, kernel_size);
		goto done;
	}

	printf("linux_loader: loaded %zu bytes of kernel at GPA 0x%x\n",
	    kernel_size, LINUX_KERNEL_GPA);

	/*
	 * Set up boot_params at 0x7000.
	 */
	bp = vm_map_gpa(ctx, LINUX_BOOT_PARAMS_GPA,
	    sizeof(struct linux_boot_params));
	if (bp == NULL) {
		error = EFAULT;
		EPRINTLN("linux_loader: cannot map boot_params at 0x%x",
		    LINUX_BOOT_PARAMS_GPA);
		goto done;
	}

	memset(bp, 0, sizeof(struct linux_boot_params));

	/*
	 * Copy the setup header from the bzImage into boot_params.
	 * The setup header starts at offset 0x1F1 in the setup region.
	 */
	memcpy(&bp->hdr, &setup_buf[0x1F1],
	    sizeof(struct linux_setup_header));

	/*
	 * Patch the setup header fields in boot_params.
	 */
	bp->hdr.type_of_loader = LINUX_LOADER_TYPE;
	bp->hdr.loadflags |= LINUX_LOADFLAG_CAN_USE_HEAP;
	bp->hdr.heap_end_ptr = 0xFE00;	/* end of real-mode heap */

	/*
	 * Set up the command line.
	 */
	if (cmdline != NULL && strlen(cmdline) > 0) {
		char *cmdline_dest;
		size_t cmdline_len;

		cmdline_len = strlen(cmdline);
		if (cmdline_len >= LINUX_CMDLINE_MAXLEN)
			cmdline_len = LINUX_CMDLINE_MAXLEN - 1;

		cmdline_dest = vm_map_gpa(ctx, LINUX_CMDLINE_GPA,
		    LINUX_CMDLINE_MAXLEN);
		if (cmdline_dest == NULL) {
			error = EFAULT;
			EPRINTLN("linux_loader: cannot map command line");
			goto done;
		}

		memcpy(cmdline_dest, cmdline, cmdline_len);
		cmdline_dest[cmdline_len] = '\0';

		bp->hdr.cmd_line_ptr = LINUX_CMDLINE_GPA;

		printf("linux_loader: cmdline = \"%s\" at GPA 0x%x\n",
		    cmdline_dest, LINUX_CMDLINE_GPA);
	}

	/*
	 * Set up E820 memory map.
	 */
	error = linux_setup_e820(bp, ctx);
	if (error != 0)
		goto done;

	printf("linux_loader: e820 entries = %d\n", bp->e820_entries);

	/*
	 * Load initrd/initramfs if provided.
	 * Place it as high as possible in lowmem, page-aligned,
	 * respecting initrd_addr_max from the kernel header.
	 */
	if (initrd_path != NULL && strlen(initrd_path) > 0) {
		int initrd_fd;
		struct stat initrd_sb;
		uint64_t lowmem;
		uint32_t initrd_max, initrd_gpa;
		void *initrd_dest;

		initrd_fd = open(initrd_path, O_RDONLY);
		if (initrd_fd < 0) {
			EPRINTLN("linux_loader: cannot open initrd '%s': %s",
			    initrd_path, strerror(errno));
			error = errno;
			goto done;
		}

		if (fstat(initrd_fd, &initrd_sb) < 0) {
			error = errno;
			EPRINTLN("linux_loader: initrd fstat failed: %s",
			    strerror(error));
			close(initrd_fd);
			goto done;
		}

		/*
		 * Determine the highest address the initrd can occupy.
		 * The kernel header provides initrd_addr_max; if zero
		 * or absent, default to 0x37FFFFFF (protocol < 2.03).
		 */
		initrd_max = bp->hdr.initrd_addr_max;
		if (initrd_max == 0)
			initrd_max = 0x37FFFFFF;

		lowmem = vm_get_lowmem_size(ctx);
		if (lowmem - 1 < initrd_max)
			initrd_max = (uint32_t)(lowmem - 1);

		/*
		 * Place initrd at the highest page-aligned address
		 * that fits below initrd_max.
		 */
		initrd_gpa = (initrd_max - (uint32_t)initrd_sb.st_size + 1)
		    & ~0xFFFU;

		initrd_dest = vm_map_gpa(ctx, initrd_gpa,
		    (size_t)initrd_sb.st_size);
		if (initrd_dest == NULL) {
			EPRINTLN("linux_loader: cannot map initrd at "
			    "GPA 0x%x (%lld bytes)",
			    initrd_gpa, (long long)initrd_sb.st_size);
			close(initrd_fd);
			error = EFAULT;
			goto done;
		}

		nread = read(initrd_fd, initrd_dest,
		    (size_t)initrd_sb.st_size);
		close(initrd_fd);

		if (nread != initrd_sb.st_size) {
			EPRINTLN("linux_loader: initrd read failed "
			    "(got %zd, expected %lld)",
			    nread, (long long)initrd_sb.st_size);
			error = EIO;
			goto done;
		}

		bp->hdr.ramdisk_image = initrd_gpa;
		bp->hdr.ramdisk_size = (uint32_t)initrd_sb.st_size;

		printf("linux_loader: initrd loaded at GPA 0x%x, "
		    "size %lld bytes\n",
		    initrd_gpa, (long long)initrd_sb.st_size);
	}

	/*
	 * Set up the GDT and CPU registers for 32-bit protected mode entry.
	 */
	error = linux_setup_gdt_and_regs(ctx, vcpu, hdr.code32_start);
	if (error != 0) {
		EPRINTLN("linux_loader: failed to set up CPU registers: %d",
		    error);
		goto done;
	}

	printf("linux_loader: entry at RIP=0x%08x, "
	    "RSI=0x%x (boot_params)\n",
	    hdr.code32_start, LINUX_BOOT_PARAMS_GPA);

done:
	if (setup_buf != NULL)
		free(setup_buf);
	if (fd >= 0)
		close(fd);

	return (error);
}
