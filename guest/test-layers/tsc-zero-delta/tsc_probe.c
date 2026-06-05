#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define SAMPLE_COUNT	10

static uint64_t
combine_u32(uint32_t lo, uint32_t hi)
{

	return (((uint64_t)hi << 32) | lo);
}

static void
measure_rdtsc_pair(uint64_t *first, uint64_t *second)
{
	uint32_t lo1, hi1, lo2, hi2;

	asm volatile(
	    "rdtsc\n\t"
	    "movl %%eax, %0\n\t"
	    "movl %%edx, %1\n\t"
	    "rdtsc"
	    : "=m"(lo1), "=m"(hi1), "=&a"(lo2), "=&d"(hi2)
	    :
	    : "memory");

	*first = combine_u32(lo1, hi1);
	*second = combine_u32(lo2, hi2);
}

static void
measure_rdtscp_pair(uint64_t *first, uint64_t *second)
{
	uint32_t lo1, hi1, lo2, hi2, aux;

	asm volatile(
	    "rdtscp\n\t"
	    "movl %%eax, %0\n\t"
	    "movl %%edx, %1\n\t"
	    "rdtscp"
	    : "=m"(lo1), "=m"(hi1), "=&a"(lo2), "=&d"(hi2), "=&c"(aux)
	    :
	    : "memory");

	(void)aux;
	*first = combine_u32(lo1, hi1);
	*second = combine_u32(lo2, hi2);
}

static void
measure_mixed_pair(uint64_t *first, uint64_t *second)
{
	uint32_t lo1, hi1, lo2, hi2, aux;

	asm volatile(
	    "rdtsc\n\t"
	    "movl %%eax, %0\n\t"
	    "movl %%edx, %1\n\t"
	    "rdtscp"
	    : "=m"(lo1), "=m"(hi1), "=&a"(lo2), "=&d"(hi2), "=&c"(aux)
	    :
	    : "memory");

	(void)aux;
	*first = combine_u32(lo1, hi1);
	*second = combine_u32(lo2, hi2);
}

static bool
report_rdtsc_samples(void)
{
	uint64_t first, second, delta;
	bool has_zero;
	int i;

	has_zero = false;
	printf("RDTSC deltas:\n");
	for (i = 0; i < SAMPLE_COUNT; i++) {
		measure_rdtsc_pair(&first, &second);
		delta = second - first;
		printf("  [%d] %llu\n", i, (unsigned long long)delta);
		if (delta == 0)
			has_zero = true;
	}

	return (has_zero);
}

static bool
report_rdtscp_samples(void)
{
	uint64_t first, second, delta;
	bool has_zero;
	int i;

	has_zero = false;
	printf("RDTSCP deltas:\n");
	for (i = 0; i < SAMPLE_COUNT; i++) {
		measure_rdtscp_pair(&first, &second);
		delta = second - first;
		printf("  [%d] %llu\n", i, (unsigned long long)delta);
		if (delta == 0)
			has_zero = true;
	}

	return (has_zero);
}

static bool
report_mixed_samples(void)
{
	uint64_t first, second, delta;
	bool has_zero;
	int i;

	has_zero = false;
	printf("RDTSC -> RDTSCP deltas:\n");
	for (i = 0; i < SAMPLE_COUNT; i++) {
		measure_mixed_pair(&first, &second);
		delta = second - first;
		printf("  [%d] %llu\n", i, (unsigned long long)delta);
		if (delta == 0)
			has_zero = true;
	}

	return (has_zero);
}

int
main(void)
{
	bool has_zero_delta;

	printf("========================================\n");
	printf("TSC ZERO DELTA PROBE\n");
	printf("========================================\n");

	has_zero_delta = false;
	has_zero_delta |= report_rdtsc_samples();
	has_zero_delta |= report_rdtscp_samples();
	has_zero_delta |= report_mixed_samples();

	if (has_zero_delta) {
		printf("FAIL\n");
		return (1);
	}

	printf("PASS\n");
	return (0);
}
