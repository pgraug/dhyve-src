#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static void
die(const char *what)
{

	fprintf(stderr, "%s: %s\n", what, strerror(errno));
	exit(1);
}

int
main(int argc, char **argv)
{
	char *buf;
	char *end;
	long iters;
	long pages;
	long i;
	long p;
	long page_sz;
	long total;
	volatile uint64_t checksum;

	if (argc != 3) {
		fprintf(stderr, "usage: page_touch <iters> <pages>\n");
		return (2);
	}

	iters = strtol(argv[1], &end, 10);
	if (*end != '\0' || iters <= 0) {
		fprintf(stderr, "invalid iters\n");
		return (2);
	}

	pages = strtol(argv[2], &end, 10);
	if (*end != '\0' || pages <= 0) {
		fprintf(stderr, "invalid pages\n");
		return (2);
	}

	page_sz = sysconf(_SC_PAGESIZE);
	if (page_sz <= 0) {
		fprintf(stderr, "invalid page size\n");
		return (2);
	}

	total = pages * page_sz;
	checksum = 0;

	for (i = 0; i < iters; i++) {
		buf = mmap(NULL, total, PROT_READ | PROT_WRITE,
		    MAP_PRIVATE | MAP_ANON, -1, 0);
		if (buf == MAP_FAILED)
			die("mmap");

		for (p = 0; p < pages; p++) {
			long off;

			off = p * page_sz;
			buf[off] = (char)(i + p);
			checksum += (unsigned char)buf[off];
		}

		if (munmap(buf, total) != 0)
			die("munmap");
	}

	printf("page_touch: success checksum=%llu\n",
	    (unsigned long long)checksum);
	return (0);
}
