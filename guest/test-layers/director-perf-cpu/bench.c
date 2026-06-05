#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static void
usage(void)
{

	fprintf(stderr, "usage: bench <iterations>\n");
	exit(2);
}

static uint64_t
parse_u64(const char *s)
{
	char *end;
	unsigned long long v;

	v = strtoull(s, &end, 10);
	if (*s == '\0' || *end != '\0')
		usage();
	return ((uint64_t)v);
}

int
main(int argc, char **argv)
{
	uint64_t checksum;
	uint64_t i;
	uint64_t iterations;
	uint64_t state;

	if (argc != 2)
		usage();

	iterations = parse_u64(argv[1]);
	if (iterations == 0)
		usage();

	state = 0x4d595df4d0f33173ULL;
	checksum = 0;
	for (i = 0; i < iterations; i++) {
		state ^= state >> 12;
		state ^= state << 25;
		state ^= state >> 27;
		state *= 0x2545f4914f6cdd1dULL;
		checksum ^= state + (i * 0x9e3779b97f4a7c15ULL);
	}

	printf("DIRECTOR_PERF_RESULT mode=cpu iterations=%" PRIu64
	    " checksum=%" PRIu64 "\n", iterations, checksum);
	return (0);
}
