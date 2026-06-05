#include <stdint.h>
#include <stdio.h>

#define VMCALL_STOP 0x0101

static void
vmcall_stop(uint64_t probe_id)
{
	register uint64_t rbx asm("rbx") = probe_id;
	register uint64_t rcx asm("rcx") = 0;
	register uint64_t rdx asm("rdx") = 0;
	register uint64_t rdi asm("rdi") = 0;

	asm volatile("vmcall"
	    :
	    : "a"((uint64_t)VMCALL_STOP), "r"(rbx), "r"(rcx), "r"(rdx),
	      "r"(rdi)
	    : "memory");
}

int
main(void)
{
	printf("director-single-process: booted\n");
	printf("director-single-process: value 170\n");
	printf("director-single-process: value 531\n");
	printf("director-single-process: value 902\n");
	fflush(stdout);
	vmcall_stop(1);

	printf("director-single-process: value 114\n");
	printf("director-single-process: value 811\n");
	printf("director-single-process: value 237\n");
	fflush(stdout);
	vmcall_stop(2);

	printf("director-single-process: value 419\n");
	printf("director-single-process: value 683\n");
	printf("director-single-process: value 75\n");
	printf("director-single-process: value 346\n");
	fflush(stdout);
	vmcall_stop(3);

	printf("director-single-process: should not reach here\n");
	return (0);
}
