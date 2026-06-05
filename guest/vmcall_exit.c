/*
 * vmcall_exit - issue VMCALL_EXIT hypercall to cleanly exit a dhyve VM.
 *
 * Usage: vmcall_exit [exit_code]
 *
 * Installed at /usr/local/bin/vmcall_exit inside the Alpine base image.
 * Statically linked so it works without dynamic linker setup.
 *
 * VMCALL calling convention (Intel VMX, ring 3):
 *   RAX = VMCALL number (VMCALL_EXIT = 0x00FF)
 *   RBX = exit code
 */

#include <stdint.h>
#include <stdlib.h>

#define VMCALL_EXIT	0x00FF

static inline void __attribute__((noreturn))
vmcall_exit(uint64_t code)
{
	register uint64_t rbx asm("rbx") = code;

	asm volatile("vmcall"
	    :
	    : "a"((uint64_t)VMCALL_EXIT), "r"(rbx)
	    : "memory");

	/* Should not reach here; loop to satisfy noreturn. */
	for (;;)
		;
}

int
main(int argc, char *argv[])
{
	uint64_t code = 0;

	if (argc >= 2)
		code = (uint64_t)atoi(argv[1]);

	vmcall_exit(code);
}
