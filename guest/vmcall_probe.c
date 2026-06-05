/*
 * vmcall_probe - issue director-facing probe hypercalls from the guest.
 *
 * Usage:
 *   vmcall_probe ready [probe_id] [arg0] [arg1] [arg2]
 *   vmcall_probe stop  [probe_id] [arg0] [arg1] [arg2]
 *
 * Up to four 64-bit arguments can be passed to the host alongside the probe id.
 */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define VMCALL_READY	0x0100
#define VMCALL_STOP	0x0101

static inline void
vmcall_probe(uint64_t call_nr, uint64_t probe_id, uint64_t arg0,
    uint64_t arg1, uint64_t arg2)
{
	register uint64_t rbx asm("rbx") = probe_id;
	register uint64_t rcx asm("rcx") = arg0;
	register uint64_t rdx asm("rdx") = arg1;
	register uint64_t rdi asm("rdi") = arg2;

	asm volatile("vmcall"
	    :
	    : "a"(call_nr), "r"(rbx), "r"(rcx), "r"(rdx), "r"(rdi)
	    : "memory");
}

static uint64_t
parse_u64(const char *value)
{
	char *end;

	end = NULL;
	return (strtoull(value, &end, 0));
}

int
main(int argc, char *argv[])
{
	uint64_t arg0;
	uint64_t arg1;
	uint64_t arg2;
	uint64_t call_nr;
	uint64_t probe_id;

	if (argc < 2) {
		fprintf(stderr,
		    "usage: vmcall_probe ready|stop [probe_id] [arg0] [arg1] [arg2]\n");
		return (1);
	}

	if (strcmp(argv[1], "ready") == 0)
		call_nr = VMCALL_READY;
	else if (strcmp(argv[1], "stop") == 0)
		call_nr = VMCALL_STOP;
	else {
		fprintf(stderr, "unknown probe type: %s\n", argv[1]);
		return (1);
	}

	probe_id = argc >= 3 ? parse_u64(argv[2]) : 0;
	arg0 = argc >= 4 ? parse_u64(argv[3]) : 0;
	arg1 = argc >= 5 ? parse_u64(argv[4]) : 0;
	arg2 = argc >= 6 ? parse_u64(argv[5]) : 0;

	vmcall_probe(call_nr, probe_id, arg0, arg1, arg2);
	return (0);
}
