/*-
 * SPDX-License-Identifier: BSD-2-Clause
 *
 * Copyright (c) 2026 dhyve contributors
 * All rights reserved.
 *
 * Linux direct kernel loader for bhyve.
 * Loads a Linux bzImage directly into guest memory using
 * the Linux x86 boot protocol.
 */

#ifndef _LINUX_LOADER_H_
#define	_LINUX_LOADER_H_

#include <stdbool.h>
#include <stdint.h>

/*
 * Linux x86 boot protocol setup header.
 * Located at offset 0x1F1 in the bzImage real-mode code.
 * See Documentation/arch/x86/boot.rst in the Linux source.
 */
struct linux_setup_header {
	uint8_t		setup_sects;		/* 0x1F1 */
	uint16_t	root_flags;		/* 0x1F2 */
	uint32_t	syssize;		/* 0x1F4 */
	uint16_t	ram_size;		/* 0x1F8 */
	uint16_t	vid_mode;		/* 0x1FA */
	uint16_t	root_dev;		/* 0x1FC */
	uint16_t	boot_flag;		/* 0x1FE - must be 0xAA55 */
	uint16_t	jump;			/* 0x200 */
	uint32_t	header;			/* 0x202 - must be "HdrS" */
	uint16_t	version;		/* 0x206 */
	uint32_t	realmode_swtch;		/* 0x208 */
	uint16_t	start_sys_seg;		/* 0x20C */
	uint16_t	kernel_version;		/* 0x20E */
	uint8_t		type_of_loader;		/* 0x210 */
	uint8_t		loadflags;		/* 0x211 */
	uint16_t	setup_move_size;	/* 0x212 */
	uint32_t	code32_start;		/* 0x214 */
	uint32_t	ramdisk_image;		/* 0x218 */
	uint32_t	ramdisk_size;		/* 0x21C */
	uint32_t	bootsect_kludge;	/* 0x220 */
	uint16_t	heap_end_ptr;		/* 0x224 */
	uint8_t		ext_loader_ver;		/* 0x226 */
	uint8_t		ext_loader_type;	/* 0x227 */
	uint32_t	cmd_line_ptr;		/* 0x228 */
	uint32_t	initrd_addr_max;	/* 0x22C */
	uint32_t	kernel_alignment;	/* 0x230 */
	uint8_t		relocatable_kernel;	/* 0x234 */
	uint8_t		min_alignment;		/* 0x235 */
	uint16_t	xloadflags;		/* 0x236 */
	uint32_t	cmdline_size;		/* 0x238 */
	uint32_t	hardware_subarch;	/* 0x23C */
	uint64_t	hardware_subarch_data;	/* 0x240 */
	uint32_t	payload_offset;		/* 0x248 */
	uint32_t	payload_length;		/* 0x24C */
	uint64_t	setup_data;		/* 0x250 */
	uint64_t	pref_address;		/* 0x258 */
	uint32_t	init_size;		/* 0x260 */
	uint32_t	handover_offset;	/* 0x264 */
	uint32_t	kernel_info_offset;	/* 0x268 */
} __attribute__((packed));

/*
 * E820 entry as expected by the Linux boot protocol in boot_params.
 */
struct linux_e820_entry {
	uint64_t	addr;
	uint64_t	size;
	uint32_t	type;
} __attribute__((packed));

#define	LINUX_E820_MAX		128
#define	LINUX_E820_RAM		1
#define	LINUX_E820_RESERVED	2
#define	LINUX_E820_ACPI		3
#define	LINUX_E820_NVS		4

/*
 * Linux boot_params (a.k.a. "zero page").
 * Placed at a known guest physical address (0x7000).
 * Only the fields we need are defined; the rest is zeroed.
 *
 * Total size: 4096 bytes (one page).
 */
struct linux_boot_params {
	/* 0x000 - 0x01F: screen_info (unused, zeroed) */
	uint8_t		screen_info[64];	/* 0x000 */
	/* 0x040 - 0x04F: apm_bios_info (unused) */
	uint8_t		apm_bios_info[20];	/* 0x040 */
	uint8_t		_pad1[4];		/* 0x054 */
	/* 0x058 - 0x05F: tboot_addr, ist_info */
	uint64_t	tboot_addr;		/* 0x058 */
	uint8_t		ist_info[16];		/* 0x060 */
	uint8_t		acpi_rsdp_addr[8];	/* 0x070 */
	uint8_t		_pad2[8];		/* 0x078 */
	/* 0x080 - 0x08F: hd0_info, hd1_info */
	uint8_t		hd0_info[16];		/* 0x080 */
	uint8_t		hd1_info[16];		/* 0x090 */
	/* 0x0A0 - 0x0A3: sys_desc_table */
	uint8_t		sys_desc_table[16];	/* 0x0A0 */
	/* 0x0B0 - 0x0BF: olpc_ofw_header */
	uint8_t		olpc_ofw_header[16];	/* 0x0B0 */
	/* 0x0C0 - 0x0CF: ext_ramdisk/cmd_line extension */
	uint32_t	ext_ramdisk_image;	/* 0x0C0 */
	uint32_t	ext_ramdisk_size;	/* 0x0C4 */
	uint32_t	ext_cmd_line_ptr;	/* 0x0C8 */
	uint8_t		_pad3[52];		/* 0x0CC */
	/* 0x100 - 0x11F: edid_info */
	uint8_t		edid_info[128];		/* 0x100 */
	/* 0x180 - 0x1BF: efi_info */
	uint8_t		efi_info[32];		/* 0x180 */
	uint32_t	alt_mem_k;		/* 0x1A0 */
	uint32_t	scratch;		/* 0x1A4 */
	uint8_t		_pad4[0x40];		/* 0x1A8 - 0x1E7 */
	uint8_t		e820_entries;		/* 0x1E8 */
	uint8_t		eddbuf_entries;		/* 0x1E9 */
	uint8_t		edd_mbr_sig_buf_entries; /* 0x1EA */
	uint8_t		kbd_status;		/* 0x1EB */
	uint8_t		secure_boot;		/* 0x1EC */
	uint8_t		_pad5[2];		/* 0x1ED */
	uint8_t		sentinel;		/* 0x1EF */
	uint8_t		_pad6;			/* 0x1F0 */
	/*
	 * 0x1F1: setup_header - copy from bzImage header
	 */
	struct linux_setup_header hdr;		/* 0x1F1 */
	/*
	 * Padding between end of setup_header and e820_table.
	 * setup_header ends at approximately 0x268 + sizeof remaining.
	 * e820_table starts at 0x2D0.
	 */
	uint8_t		_pad7[0x2D0 - (0x1F1 + sizeof(struct linux_setup_header))];
	/*
	 * 0x2D0: E820 memory map
	 */
	struct linux_e820_entry e820_table[LINUX_E820_MAX]; /* 0x2D0 */
} __attribute__((packed));

/*
 * Guest physical addresses for Linux boot protocol.
 */
#define	LINUX_BOOT_PARAMS_GPA	0x7000	/* boot_params / zero page */
#define	LINUX_CMDLINE_GPA	0x8000	/* command line string */
#define	LINUX_CMDLINE_MAXLEN	2048	/* max command line length */
#define	LINUX_KERNEL_GPA	0x100000 /* protected-mode kernel load addr */
#define	LINUX_GDT_GPA		0x6000	/* GDT for initial CPU state */

/* Setup header magic values */
#define	LINUX_HDRS_MAGIC	0x53726448	/* "HdrS" */
#define	LINUX_BOOT_FLAG		0xAA55
#define	LINUX_LOADER_TYPE	0xFF		/* undefined/custom loader */

/* Loadflags */
#define	LINUX_LOADFLAG_LOADED_HIGH	0x01
#define	LINUX_LOADFLAG_CAN_USE_HEAP	0x80

struct vmctx;
struct vcpu;

int	load_linux_kernel(struct vmctx *ctx, struct vcpu *vcpu,
	    const char *kernel_path, const char *initrd_path,
	    const char *cmdline);
bool	linux_boot(void);

#endif /* _LINUX_LOADER_H_ */
