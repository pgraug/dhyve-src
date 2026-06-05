#include <stdint.h>

int
main(void)
{
	volatile uint64_t x;

	x = 0;
	for (;;) {
		x++;
		if ((x & ((1ULL << 20) - 1)) == 0)
			asm volatile("" ::: "memory");
	}
}
