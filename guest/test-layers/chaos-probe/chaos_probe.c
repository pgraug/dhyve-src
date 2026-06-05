#define _GNU_SOURCE

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/netlink.h>
#include <linux/rtnetlink.h>
#include <mqueue.h>
#include <netinet/in.h>
#include <pthread.h>
#include <sched.h>
#include <semaphore.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/inotify.h>
#include <sys/mman.h>
#include <sys/mount.h>
#include <sys/prctl.h>
#include <sys/ptrace.h>
#include <sys/random.h>
#include <sys/resource.h>
#include <sys/signalfd.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysinfo.h>
#include <sys/time.h>
#include <sys/timerfd.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

/* Fallback syscall numbers for x86_64 */
#ifndef __NR_memfd_create
#define __NR_memfd_create 319
#endif
#ifndef SYS_arch_prctl
#define SYS_arch_prctl 158
#endif
#ifndef SYS_capget
#define SYS_capget 125
#endif
#ifndef SYS_getcpu
#define SYS_getcpu 309
#endif
#ifndef SYS_gettid
#define SYS_gettid 186
#endif

/* Fallback constants */
#ifndef GRND_NONBLOCK
#define GRND_NONBLOCK 1
#endif
#ifndef GRND_RANDOM
#define GRND_RANDOM 2
#endif
#ifndef MADV_REMOVE
#define MADV_REMOVE 9
#endif
#ifndef MADV_FREE
#define MADV_FREE 8
#endif
#ifndef MFD_CLOEXEC
#define MFD_CLOEXEC 1
#endif
#ifndef ARCH_SET_GS
#define ARCH_SET_GS 0x1001
#endif
#ifndef ARCH_SET_FS
#define ARCH_SET_FS 0x1002
#endif
#ifndef ARCH_GET_FS
#define ARCH_GET_FS 0x1003
#endif
#ifndef ARCH_GET_GS
#define ARCH_GET_GS 0x1004
#endif
#ifndef SPLICE_F_NONBLOCK
#define SPLICE_F_NONBLOCK 2
#endif

/* Capability structs for capget syscall */
struct cap_hdr {
  uint32_t version;
  int32_t pid;
};

struct cap_data {
  uint32_t effective;
  uint32_t permitted;
  uint32_t inheritable;
};

static void hash_update(uint64_t *h, const void *buf, size_t len) {
  const uint8_t *p;

  p = buf;
  for (size_t i = 0; i < len; i++) {
    *h ^= p[i];
    *h *= 1099511628211ULL;
  }
}

static void hash_update_u64(uint64_t *h, uint64_t v) {
  hash_update(h, &v, sizeof(v));
}

static void hash_update_int(uint64_t *h, int v) {
  hash_update_u64(h, (uint64_t)(uint32_t)v);
}

static void print_result(const char *subphase, int rc, uint64_t h) {
  printf("subphase=%s rc=%d hash=%016llx\n", subphase, rc,
         (unsigned long long)h);
}

/* Read file, hash contents. Returns 0 on success, -1 on error. */
static int hash_file_contents(const char *path, uint64_t *outhash,
                              size_t *outsize) {
  int fd;
  ssize_t n;
  char buf[4096];
  uint64_t h;
  size_t total;

  fd = open(path, O_RDONLY | O_CLOEXEC);
  if (fd < 0)
    return (-1);

  h = 1469598103934665603ULL;
  total = 0;
  while ((n = read(fd, buf, sizeof(buf))) > 0) {
    hash_update(&h, buf, (size_t)n);
    total += (size_t)n;
  }
  close(fd);

  if (n < 0)
    return (-1);

  *outhash = h;
  *outsize = total;
  return (0);
}

/* Hash directory entries (sorted by name for determinism). */
static int hash_dir_entries(const char *path, uint64_t *outhash) {
  struct dirent **ents;
  int n;
  uint64_t h;

  n = scandir(path, &ents, NULL, alphasort);
  if (n < 0)
    return (-1);

  h = 1469598103934665603ULL;
  for (int i = 0; i < n; i++) {
    if (ents[i]->d_name[0] == '.' &&
        (ents[i]->d_name[1] == '\0' ||
         (ents[i]->d_name[1] == '.' && ents[i]->d_name[2] == '\0'))) {
      free(ents[i]);
      continue;
    }
    hash_update(&h, ents[i]->d_name, strlen(ents[i]->d_name));
    hash_update_u64(&h, (uint64_t)ents[i]->d_type);
    free(ents[i]);
  }
  free(ents);

  *outhash = h;
  return (0);
}

static uint64_t rdtsc(void) {
  uint32_t lo, hi;

  __asm__ __volatile__("rdtsc" : "=a"(lo), "=d"(hi));
  return (((uint64_t)hi << 32) | lo);
}

static uint64_t rdtscp(void) {
  uint32_t lo, hi, aux;

  __asm__ __volatile__("rdtscp" : "=a"(lo), "=d"(hi), "=c"(aux));
  (void)aux;
  return (((uint64_t)hi << 32) | lo);
}

static void cpuid_leaf(uint32_t leaf, uint32_t *eax, uint32_t *ebx,
                       uint32_t *ecx, uint32_t *edx) {
  __asm__ __volatile__("cpuid"
                       : "=a"(*eax), "=b"(*ebx), "=c"(*ecx), "=d"(*edx)
                       : "a"(leaf));
}

static int rdrand64(uint64_t *out) {
  unsigned char ok;

  __asm__ __volatile__("rdrand %0; setc %1" : "=r"(*out), "=qm"(ok));
  return (ok);
}

static int rdseed64(uint64_t *out) {
  unsigned char ok;

  __asm__ __volatile__("rdseed %0; setc %1" : "=r"(*out), "=qm"(ok));
  return (ok);
}

/* -------------------------------------------------------------------------- */
/* entropy                                                                    */
/* -------------------------------------------------------------------------- */
static int cmd_entropy(int argc, char **argv) {
  const char *subphase;
  uint8_t buf[32];
  ssize_t n;
  uint64_t h;
  int fd;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: entropy <subphase>\n");
    return (2);
  }
  subphase = argv[2];
  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "getrandom") == 0) {
    n = getrandom(buf, sizeof(buf), 0);
    if (n == (ssize_t)sizeof(buf))
      hash_update(&h, buf, sizeof(buf));
    else
      rc = (n < 0) ? errno : -1;
  } else if (strcmp(subphase, "getentropy") == 0) {
    n = getentropy(buf, sizeof(buf));
    if (n == 0)
      hash_update(&h, buf, sizeof(buf));
    else
      rc = (n < 0) ? errno : -1;
  } else if (strcmp(subphase, "urandom") == 0) {
    fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd >= 0) {
      n = read(fd, buf, sizeof(buf));
      if (n == (ssize_t)sizeof(buf))
        hash_update(&h, buf, sizeof(buf));
      else
        rc = (n < 0) ? errno : -1;
      close(fd);
    } else {
      rc = errno;
    }
  } else if (strcmp(subphase, "random-nb") == 0) {
    fd = open("/dev/random", O_RDONLY | O_NONBLOCK | O_CLOEXEC);
    if (fd >= 0) {
      n = read(fd, buf, sizeof(buf));
      if (n == (ssize_t)sizeof(buf))
        hash_update(&h, buf, sizeof(buf));
      else
        rc = (n < 0) ? errno : -1;
      close(fd);
    } else {
      rc = errno;
    }
  } else if (strcmp(subphase, "grnd-nonblock") == 0) {
    n = getrandom(buf, sizeof(buf), GRND_NONBLOCK);
    if (n == (ssize_t)sizeof(buf))
      hash_update(&h, buf, sizeof(buf));
    else
      rc = (n < 0) ? errno : -1;
  } else if (strcmp(subphase, "grnd-random-nb") == 0) {
    n = getrandom(buf, sizeof(buf), GRND_RANDOM | GRND_NONBLOCK);
    if (n == (ssize_t)sizeof(buf))
      hash_update(&h, buf, sizeof(buf));
    else
      rc = (n < 0) ? errno : -1;
  } else {
    fprintf(stderr, "unknown entropy subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* timers                                                                     */
/* -------------------------------------------------------------------------- */
static int cmd_timers(int argc, char **argv) {
  (void)argc;
  (void)argv;

  const clockid_t clocks[] = {
      CLOCK_REALTIME,           CLOCK_MONOTONIC,
      CLOCK_PROCESS_CPUTIME_ID, CLOCK_THREAD_CPUTIME_ID,
      CLOCK_BOOTTIME,           CLOCK_MONOTONIC_RAW,
      CLOCK_REALTIME_COARSE,    CLOCK_MONOTONIC_COARSE,
      CLOCK_BOOTTIME_ALARM,     CLOCK_TAI,
  };
  struct timespec ts;
  uint64_t h;
  int rc;

  h = 1469598103934665603ULL;
  rc = 0;

  for (size_t i = 0; i < sizeof(clocks) / sizeof(clocks[0]); i++) {
    if (clock_gettime(clocks[i], &ts) == 0) {
      hash_update_u64(&h, (uint64_t)ts.tv_sec);
      hash_update_u64(&h, (uint64_t)ts.tv_nsec);
    } else {
      hash_update_int(&h, errno);
      rc = errno;
    }
  }

  hash_update_u64(&h, rdtsc());
  hash_update_u64(&h, rdtscp());

  unsigned cpu, node;
  if (syscall(SYS_getcpu, &cpu, &node, NULL) == 0) {
    hash_update_u64(&h, cpu);
    hash_update_u64(&h, node);
  } else {
    hash_update_int(&h, errno);
    rc = errno;
  }

  print_result("timers", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* memory                                                                     */
/* -------------------------------------------------------------------------- */
static int cmd_memory(int argc, char **argv) {
  const char *subphase;
  long page_sz;
  long pages;
  long iters;
  char *buf;
  uint64_t h;
  int rc;
  int fd;

  if (argc < 5) {
    fprintf(stderr, "usage: memory <subphase> <pages> <iters>\n");
    return (2);
  }
  subphase = argv[2];
  pages = strtol(argv[3], NULL, 10);
  iters = strtol(argv[4], NULL, 10);
  if (pages <= 0 || iters <= 0) {
    fprintf(stderr, "invalid args\n");
    return (2);
  }

  page_sz = sysconf(_SC_PAGESIZE);
  if (page_sz <= 0)
    page_sz = 4096;

  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "mmap-anon") == 0) {
    for (long i = 0; i < iters; i++) {
      buf = mmap(NULL, (size_t)(pages * page_sz), PROT_READ | PROT_WRITE,
                 MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
      if (buf == MAP_FAILED) {
        rc = errno;
        break;
      }
      for (long p = 0; p < pages; p++) {
        buf[p * page_sz] = (char)(i + p);
        h += (unsigned char)buf[p * page_sz];
      }
      munmap(buf, (size_t)(pages * page_sz));
    }
  } else if (strcmp(subphase, "mmap-file") == 0) {
    fd = syscall(__NR_memfd_create, "chaos", MFD_CLOEXEC);
    if (fd < 0) {
      rc = errno;
    } else {
      if (ftruncate(fd, pages * page_sz) < 0)
        rc = errno;
      for (long i = 0; i < iters && rc == 0; i++) {
        buf = mmap(NULL, (size_t)(pages * page_sz), PROT_READ | PROT_WRITE,
                   MAP_SHARED, fd, 0);
        if (buf == MAP_FAILED) {
          rc = errno;
          break;
        }
        for (long p = 0; p < pages; p++) {
          buf[p * page_sz] = (char)(i + p);
          h += (unsigned char)buf[p * page_sz];
        }
        munmap(buf, (size_t)(pages * page_sz));
      }
      close(fd);
    }
  } else if (strcmp(subphase, "mincore") == 0) {
    buf = mmap(NULL, (size_t)(pages * page_sz), PROT_READ | PROT_WRITE,
               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (buf == MAP_FAILED) {
      rc = errno;
    } else {
      for (long p = 0; p < pages; p++)
        buf[p * page_sz] = (char)p;
      unsigned char *vec = calloc((size_t)pages, 1);
      if (vec == NULL) {
        rc = ENOMEM;
      } else {
        if (mincore(buf, (size_t)(pages * page_sz), vec) == 0) {
          hash_update(&h, vec, (size_t)pages);
        } else {
          rc = errno;
        }
        free(vec);
      }
      munmap(buf, (size_t)(pages * page_sz));
    }
  } else if (strcmp(subphase, "madvise") == 0) {
    buf = mmap(NULL, (size_t)(pages * page_sz), PROT_READ | PROT_WRITE,
               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (buf == MAP_FAILED) {
      rc = errno;
    } else {
      for (long p = 0; p < pages; p++)
        buf[p * page_sz] = (char)p;
      int adv[] = {MADV_SEQUENTIAL, MADV_RANDOM, MADV_DONTNEED, MADV_FREE,
                   MADV_REMOVE};
      for (size_t i = 0; i < sizeof(adv) / sizeof(adv[0]); i++) {
        int r = madvise(buf, (size_t)(pages * page_sz), adv[i]);
        hash_update_int(&h, r);
        if (r < 0)
          hash_update_int(&h, errno);
      }
      munmap(buf, (size_t)(pages * page_sz));
    }
  } else if (strcmp(subphase, "mlock") == 0) {
    buf = mmap(NULL, (size_t)(pages * page_sz), PROT_READ | PROT_WRITE,
               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (buf == MAP_FAILED) {
      rc = errno;
    } else {
      for (long p = 0; p < pages; p++)
        buf[p * page_sz] = (char)p;
      if (mlock(buf, (size_t)(pages * page_sz)) == 0) {
        for (long p = 0; p < pages; p++)
          h += (unsigned char)buf[p * page_sz];
        munlock(buf, (size_t)(pages * page_sz));
      } else {
        rc = errno;
      }
      munmap(buf, (size_t)(pages * page_sz));
    }
  } else if (strcmp(subphase, "mprotect") == 0) {
    buf = mmap(NULL, (size_t)(pages * page_sz), PROT_NONE,
               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (buf == MAP_FAILED) {
      rc = errno;
    } else {
      int prot[] = {PROT_READ, PROT_WRITE, PROT_READ | PROT_WRITE};
      for (size_t i = 0; i < sizeof(prot) / sizeof(prot[0]); i++) {
        if (mprotect(buf, (size_t)(pages * page_sz), prot[i]) == 0) {
          buf[0] = (char)i;
          hash_update_int(&h, buf[0]);
        } else {
          hash_update_int(&h, errno);
        }
      }
      munmap(buf, (size_t)(pages * page_sz));
    }
  } else {
    fprintf(stderr, "unknown memory subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* proc / sysfs                                                               */
/* -------------------------------------------------------------------------- */
static int cmd_proc(int argc, char **argv) {
  const char *path;
  uint64_t h;
  size_t sz;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: proc <path>\n");
    return (2);
  }
  path = argv[2];

  if (hash_file_contents(path, &h, &sz) == 0) {
    rc = 0;
  } else {
    h = 1469598103934665603ULL;
    hash_update_int(&h, errno);
    rc = errno;
  }

  printf("subphase=proc path=%s rc=%d hash=%016llx size=%zu\n", path, rc,
         (unsigned long long)h, sz);
  return (0);
}

static int cmd_sysfs(int argc, char **argv) {
  const char *path;
  uint64_t h;
  size_t sz;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: sysfs <path>\n");
    return (2);
  }
  path = argv[2];

  if (hash_file_contents(path, &h, &sz) == 0) {
    rc = 0;
  } else if (hash_dir_entries(path, &h) == 0) {
    rc = 0;
    sz = 0;
  } else {
    h = 1469598103934665603ULL;
    hash_update_int(&h, errno);
    rc = errno;
    sz = 0;
  }

  printf("subphase=sysfs path=%s rc=%d hash=%016llx size=%zu\n", path, rc,
         (unsigned long long)h, sz);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* sched                                                                      */
/* -------------------------------------------------------------------------- */
static int cmd_sched(int argc, char **argv) {
  const char *subphase;
  uint64_t h;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: sched <subphase> [arg]\n");
    return (2);
  }
  subphase = argv[2];
  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "nice") == 0) {
    int old = getpriority(PRIO_PROCESS, 0);
    hash_update_int(&h, old);
    if (setpriority(PRIO_PROCESS, 0, 0) == 0) {
      int neu = getpriority(PRIO_PROCESS, 0);
      hash_update_int(&h, neu);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "affinity") == 0) {
    cpu_set_t set, old;
    CPU_ZERO(&set);
    CPU_SET(0, &set);
    if (sched_getaffinity(0, sizeof(old), &old) == 0)
      hash_update(&h, &old, sizeof(old));
    else
      hash_update_int(&h, errno);
    if (sched_setaffinity(0, sizeof(set), &set) == 0) {
      cpu_set_t neu;
      if (sched_getaffinity(0, sizeof(neu), &neu) == 0)
        hash_update(&h, &neu, sizeof(neu));
      else
        hash_update_int(&h, errno);
      sched_setaffinity(0, sizeof(old), &old);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "yield-loop") == 0) {
    if (argc < 4) {
      fprintf(stderr, "usage: sched yield-loop <count>\n");
      return (2);
    }
    long count = strtol(argv[3], NULL, 10);
    for (long i = 0; i < count; i++) {
      sched_yield();
      hash_update_u64(&h, (uint64_t)i);
    }
  } else {
    fprintf(stderr, "unknown sched subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* signals                                                                    */
/* -------------------------------------------------------------------------- */
static volatile sig_atomic_t sigusr1_flag;

static void sigusr1_handler(int sig, siginfo_t *info, void *ctx) {
  (void)sig;
  (void)ctx;
  sigusr1_flag = (sig_atomic_t)info->si_code;
}

static int cmd_signals(int argc, char **argv) {
  const char *subphase;
  struct sigaction sa;
  sigset_t set, old;
  uint64_t h;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: signals <subphase>\n");
    return (2);
  }
  subphase = argv[2];
  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "raise") == 0) {
    memset(&sa, 0, sizeof(sa));
    sa.sa_sigaction = sigusr1_handler;
    sa.sa_flags = SA_SIGINFO;
    sigemptyset(&sa.sa_mask);
    if (sigaction(SIGUSR1, &sa, NULL) == 0) {
      sigusr1_flag = 0;
      raise(SIGUSR1);
      hash_update_u64(&h, (uint64_t)sigusr1_flag);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "sigtimedwait") == 0) {
    sigemptyset(&set);
    sigaddset(&set, SIGUSR2);
    if (sigprocmask(SIG_BLOCK, &set, &old) == 0) {
      raise(SIGUSR2);
      struct timespec ts = {0, 0};
      siginfo_t info;
      if (sigtimedwait(&set, &info, &ts) > 0)
        hash_update_u64(&h, (uint64_t)info.si_signo);
      else
        hash_update_int(&h, errno);
      sigprocmask(SIG_SETMASK, &old, NULL);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "signalfd") == 0) {
    sigemptyset(&set);
    sigaddset(&set, SIGUSR1);
    if (sigprocmask(SIG_BLOCK, &set, &old) == 0) {
      int sfd = signalfd(-1, &set, SFD_NONBLOCK | SFD_CLOEXEC);
      if (sfd >= 0) {
        raise(SIGUSR1);
        struct signalfd_siginfo fdsi;
        ssize_t n = read(sfd, &fdsi, sizeof(fdsi));
        if (n == (ssize_t)sizeof(fdsi))
          hash_update_u64(&h, (uint64_t)fdsi.ssi_signo);
        else
          hash_update_int(&h, errno);
        close(sfd);
      } else {
        rc = errno;
        hash_update_int(&h, errno);
      }
      sigprocmask(SIG_SETMASK, &old, NULL);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "alarm") == 0) {
    unsigned int old = alarm(1);
    hash_update_u64(&h, old);
    unsigned int neu = alarm(0);
    hash_update_u64(&h, neu);
  } else {
    fprintf(stderr, "unknown signals subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* pollables                                                                  */
/* -------------------------------------------------------------------------- */
static int cmd_pollables(int argc, char **argv) {
  const char *subphase;
  uint64_t h;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: pollables <subphase>\n");
    return (2);
  }
  subphase = argv[2];
  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "eventfd") == 0) {
    int fd = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    if (fd >= 0) {
      uint64_t val = 42;
      if (write(fd, &val, sizeof(val)) == (ssize_t)sizeof(val)) {
        uint64_t rd;
        if (read(fd, &rd, sizeof(rd)) == (ssize_t)sizeof(rd))
          hash_update_u64(&h, rd);
        else
          hash_update_int(&h, errno);
      } else {
        hash_update_int(&h, errno);
        rc = errno;
      }
      close(fd);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "timerfd") == 0) {
    int fd = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC);
    if (fd >= 0) {
      struct itimerspec its = {{0, 0}, {0, 1}};
      if (timerfd_settime(fd, 0, &its, NULL) == 0) {
        uint64_t exp;
        ssize_t n = read(fd, &exp, sizeof(exp));
        if (n == (ssize_t)sizeof(exp))
          hash_update_u64(&h, exp);
        else
          hash_update_int(&h, errno);
      } else {
        rc = errno;
        hash_update_int(&h, errno);
      }
      close(fd);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "pipe-splice") == 0) {
    int p1[2], p2[2];
    if (pipe(p1) == 0 && pipe(p2) == 0) {
      char data[64] = "chaos-probe-pipe-splice-data";
      if (write(p1[1], data, sizeof(data)) == (ssize_t)sizeof(data)) {
        char buf[64];
        ssize_t n;
        n = tee(p1[0], p2[1], sizeof(data), SPLICE_F_NONBLOCK);
        hash_update_int(&h, (int)n);
        n = splice(p1[0], NULL, p2[1], NULL, sizeof(data), SPLICE_F_NONBLOCK);
        hash_update_int(&h, (int)n);
        n = read(p2[0], buf, sizeof(buf));
        hash_update_int(&h, (int)n);
        if (n > 0)
          hash_update(&h, buf, (size_t)n);
      } else {
        rc = errno;
        hash_update_int(&h, errno);
      }
      close(p1[0]);
      close(p1[1]);
      close(p2[0]);
      close(p2[1]);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "epoll") == 0) {
    int efd = epoll_create1(EPOLL_CLOEXEC);
    if (efd >= 0) {
      int p[2];
      if (pipe(p) == 0) {
        struct epoll_event ev;
        ev.events = EPOLLIN;
        ev.data.u32 = 0;
        if (epoll_ctl(efd, EPOLL_CTL_ADD, p[0], &ev) == 0) {
          char c = 'x';
          write(p[1], &c, 1);
          struct epoll_event rev;
          int nfds = epoll_wait(efd, &rev, 1, 0);
          hash_update_int(&h, nfds);
          if (nfds > 0)
            hash_update_u64(&h, rev.events);
        } else {
          rc = errno;
          hash_update_int(&h, errno);
        }
        close(p[0]);
        close(p[1]);
      } else {
        rc = errno;
        hash_update_int(&h, errno);
      }
      close(efd);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else {
    fprintf(stderr, "unknown pollables subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* sockets                                                                    */
/* -------------------------------------------------------------------------- */
static int cmd_sockets(int argc, char **argv) {
  const char *subphase;
  uint64_t h;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: sockets <subphase>\n");
    return (2);
  }
  subphase = argv[2];
  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "unix-stream") == 0) {
    int sv[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0) {
      char msg[] = "unix-stream-test";
      if (write(sv[0], msg, sizeof(msg)) == (ssize_t)sizeof(msg)) {
        char buf[64];
        ssize_t n = read(sv[1], buf, sizeof(buf));
        if (n > 0)
          hash_update(&h, buf, (size_t)n);
        else
          hash_update_int(&h, errno);
      } else {
        rc = errno;
        hash_update_int(&h, errno);
      }
      close(sv[0]);
      close(sv[1]);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "unix-dgram") == 0) {
    int sv[2];
    if (socketpair(AF_UNIX, SOCK_DGRAM, 0, sv) == 0) {
      char msg[] = "unix-dgram-test";
      if (send(sv[0], msg, sizeof(msg), 0) == (ssize_t)sizeof(msg)) {
        char buf[64];
        ssize_t n = recv(sv[1], buf, sizeof(buf), 0);
        if (n > 0)
          hash_update(&h, buf, (size_t)n);
        else
          hash_update_int(&h, errno);
      } else {
        rc = errno;
        hash_update_int(&h, errno);
      }
      close(sv[0]);
      close(sv[1]);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "inet-loopback") == 0) {
    int listen_fd = socket(AF_INET, SOCK_STREAM, 0);
    if (listen_fd >= 0) {
      int yes = 1;
      setsockopt(listen_fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
      struct sockaddr_in addr = {0};
      addr.sin_family = AF_INET;
      addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
      addr.sin_port = 0;
      if (bind(listen_fd, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
        socklen_t len = sizeof(addr);
        getsockname(listen_fd, (struct sockaddr *)&addr, &len);
        hash_update_u64(&h, ntohs(addr.sin_port));
        struct timeval rcvto = {.tv_sec = 2, .tv_usec = 0};
        setsockopt(listen_fd, SOL_SOCKET, SO_RCVTIMEO, &rcvto, sizeof(rcvto));
        if (listen(listen_fd, 1) == 0) {
          pid_t pid = fork();
          if (pid == 0) {
            int conn = socket(AF_INET, SOCK_STREAM, 0);
            if (conn >= 0) {
              struct timeval sndto = {.tv_sec = 2, .tv_usec = 0};
              setsockopt(conn, SOL_SOCKET, SO_SNDTIMEO, &sndto, sizeof(sndto));
              if (connect(conn, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
                char msg[] = "inet-test";
                send(conn, msg, sizeof(msg), 0);
              }
              close(conn);
            }
            _exit(0);
          } else if (pid > 0) {
            int acc = accept(listen_fd, NULL, NULL);
            if (acc >= 0) {
              char buf[64];
              ssize_t n = read(acc, buf, sizeof(buf));
              if (n > 0)
                hash_update(&h, buf, (size_t)n);
              else
                hash_update_int(&h, errno);
              close(acc);
            } else {
              hash_update_int(&h, errno);
              rc = errno;
            }
            waitpid(pid, NULL, 0);
          } else {
            rc = errno;
            hash_update_int(&h, errno);
          }
        } else {
          rc = errno;
          hash_update_int(&h, errno);
        }
      } else {
        rc = errno;
        hash_update_int(&h, errno);
      }
      close(listen_fd);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else {
    fprintf(stderr, "unknown sockets subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* namespaces                                                                 */
/* -------------------------------------------------------------------------- */
static int cmd_namespaces(int argc, char **argv) {
  const char *subphase;
  uint64_t h;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: namespaces <subphase>\n");
    return (2);
  }
  subphase = argv[2];
  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "read-ns") == 0) {
    const char *nsfiles[] = {"user", "mnt", "net",   "pid",
                             "uts",  "ipc", "cgroup"};
    for (size_t i = 0; i < sizeof(nsfiles) / sizeof(nsfiles[0]); i++) {
      char path[128];
      snprintf(path, sizeof(path), "/proc/self/ns/%s", nsfiles[i]);
      char link[128];
      ssize_t n = readlink(path, link, sizeof(link) - 1);
      if (n > 0) {
        link[n] = '\0';
        hash_update(&h, link, (size_t)n);
      } else {
        hash_update_int(&h, errno);
      }
    }
  } else if (strcmp(subphase, "unshare-net") == 0) {
    if (unshare(CLONE_NEWNET) == 0) {
      char link[128];
      ssize_t n = readlink("/proc/self/ns/net", link, sizeof(link) - 1);
      if (n > 0) {
        link[n] = '\0';
        hash_update(&h, link, (size_t)n);
      }
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "unshare-mnt") == 0) {
    if (unshare(CLONE_NEWNS) == 0) {
      char link[128];
      ssize_t n = readlink("/proc/self/ns/mnt", link, sizeof(link) - 1);
      if (n > 0) {
        link[n] = '\0';
        hash_update(&h, link, (size_t)n);
      }
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "unshare-pid") == 0) {
    if (unshare(CLONE_NEWPID) == 0) {
      char link[128];
      ssize_t n = readlink("/proc/self/ns/pid", link, sizeof(link) - 1);
      if (n > 0) {
        link[n] = '\0';
        hash_update(&h, link, (size_t)n);
      }
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "unshare-user") == 0) {
    if (unshare(CLONE_NEWUSER) == 0) {
      char link[128];
      ssize_t n = readlink("/proc/self/ns/user", link, sizeof(link) - 1);
      if (n > 0) {
        link[n] = '\0';
        hash_update(&h, link, (size_t)n);
      }
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else {
    fprintf(stderr, "unknown namespaces subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* cgroups                                                                    */
/* -------------------------------------------------------------------------- */
static int cmd_cgroups(int argc, char **argv) {
  const char *subphase;
  uint64_t h;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: cgroups <subphase>\n");
    return (2);
  }
  subphase = argv[2];
  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "read-hierarchy") == 0) {
    size_t sz;
    if (hash_file_contents("/sys/fs/cgroup/cgroup.controllers", &h, &sz) != 0)
      hash_update_int(&h, errno);
    if (hash_file_contents("/sys/fs/cgroup/cgroup.subtree_control", &h, &sz) !=
        0)
      hash_update_int(&h, errno);
    if (hash_file_contents("/sys/fs/cgroup/cpu.stat", &h, &sz) != 0)
      hash_update_int(&h, errno);
    if (hash_file_contents("/sys/fs/cgroup/memory.current", &h, &sz) != 0)
      hash_update_int(&h, errno);
  } else if (strcmp(subphase, "write-cpu-max") == 0) {
    int fd = open("/sys/fs/cgroup/cpu.max", O_WRONLY | O_CLOEXEC);
    if (fd >= 0) {
      ssize_t n = write(fd, "max 100000\n", 11);
      if (n < 0)
        rc = errno;
      hash_update_int(&h, (int)n);
      close(fd);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "write-memory-max") == 0) {
    int fd = open("/sys/fs/cgroup/memory.max", O_WRONLY | O_CLOEXEC);
    if (fd >= 0) {
      ssize_t n = write(fd, "max\n", 4);
      if (n < 0)
        rc = errno;
      hash_update_int(&h, (int)n);
      close(fd);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else {
    fprintf(stderr, "unknown cgroups subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* cpuid                                                                      */
/* -------------------------------------------------------------------------- */
static int cmd_cpuid(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint32_t eax, ebx, ecx, edx;
  uint64_t h;
  int rc;

  h = 1469598103934665603ULL;
  rc = 0;

  uint32_t leaves[] = {0, 1, 4, 7, 0x80000000, 0x80000001};
  for (size_t i = 0; i < sizeof(leaves) / sizeof(leaves[0]); i++) {
    cpuid_leaf(leaves[i], &eax, &ebx, &ecx, &edx);
    hash_update_u64(&h, eax);
    hash_update_u64(&h, ebx);
    hash_update_u64(&h, ecx);
    hash_update_u64(&h, edx);
  }

  /* Check RDRAND and RDSEED support via leaf 1 ECX bit 30 and leaf 7
   * EBX bit 18 */
  cpuid_leaf(1, &eax, &ebx, &ecx, &edx);
  bool has_rdrand = (ecx & (1U << 30)) != 0;
  cpuid_leaf(7, &eax, &ebx, &ecx, &edx);
  bool has_rdseed = (ebx & (1U << 18)) != 0;

  if (has_rdrand) {
    uint64_t v;
    if (rdrand64(&v))
      hash_update_u64(&h, v);
    else
      hash_update_int(&h, -1);
  } else {
    hash_update_int(&h, -2);
  }

  if (has_rdseed) {
    uint64_t v;
    if (rdseed64(&v))
      hash_update_u64(&h, v);
    else
      hash_update_int(&h, -1);
  } else {
    hash_update_int(&h, -2);
  }

  print_result("cpuid", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* syscalls                                                                   */
/* -------------------------------------------------------------------------- */
static int cmd_syscalls(int argc, char **argv) {
  const char *subphase;
  uint64_t h;
  int rc;

  if (argc < 3) {
    fprintf(stderr, "usage: syscalls <subphase>\n");
    return (2);
  }
  subphase = argv[2];
  h = 1469598103934665603ULL;
  rc = 0;

  if (strcmp(subphase, "prctl") == 0) {
    int v = prctl(PR_GET_DUMPABLE);
    hash_update_int(&h, v);
    if (prctl(PR_SET_DUMPABLE, 1) == 0) {
      v = prctl(PR_GET_DUMPABLE);
      hash_update_int(&h, v);
    } else {
      hash_update_int(&h, errno);
    }
    char name[17] = {0};
    if (prctl(PR_SET_NAME, "chaos-probe") == 0) {
      if (prctl(PR_GET_NAME, name) == 0)
        hash_update(&h, name, sizeof(name));
      else
        hash_update_int(&h, errno);
    } else {
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "arch_prctl") == 0) {
    unsigned long addr;
    if (syscall(SYS_arch_prctl, ARCH_GET_FS, &addr) == 0)
      hash_update_u64(&h, addr);
    else
      hash_update_int(&h, errno);
    if (syscall(SYS_arch_prctl, ARCH_GET_GS, &addr) == 0)
      hash_update_u64(&h, addr);
    else
      hash_update_int(&h, errno);
  } else if (strcmp(subphase, "uname") == 0) {
    struct utsname u;
    if (uname(&u) == 0) {
      hash_update(&h, u.release, strlen(u.release));
      hash_update(&h, u.version, strlen(u.version));
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "sysinfo") == 0) {
    struct sysinfo si;
    if (sysinfo(&si) == 0) {
      hash_update_u64(&h, (uint64_t)si.uptime);
      hash_update_u64(&h, si.loads[0]);
      hash_update_u64(&h, si.totalram);
      hash_update_u64(&h, si.freeram);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "getcpu") == 0) {
    unsigned cpu, node;
    if (syscall(SYS_getcpu, &cpu, &node, NULL) == 0) {
      hash_update_u64(&h, cpu);
      hash_update_u64(&h, node);
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "capget") == 0) {
    struct cap_hdr hdr = {0};
    struct cap_data data[2] = {0};
    hdr.version = 0x20080522; /* _LINUX_CAPABILITY_VERSION_3 */
    hdr.pid = 0;
    if (syscall(SYS_capget, &hdr, data) == 0) {
      hash_update(&h, data, sizeof(data));
    } else {
      rc = errno;
      hash_update_int(&h, errno);
    }
  } else if (strcmp(subphase, "getuid") == 0) {
    hash_update_u64(&h, getuid());
    hash_update_u64(&h, geteuid());
    hash_update_u64(&h, getgid());
    hash_update_u64(&h, getegid());
  } else if (strcmp(subphase, "getpid") == 0) {
    hash_update_u64(&h, getpid());
    hash_update_u64(&h, getppid());
    hash_update_u64(&h, getsid(0));
    hash_update_u64(&h, getpgrp());
    hash_update_u64(&h, syscall(SYS_gettid));
  } else {
    fprintf(stderr, "unknown syscalls subphase: %s\n", subphase);
    return (2);
  }

  print_result(subphase, rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* thread-stress                                                              */
/* -------------------------------------------------------------------------- */
struct thread_ctx {
  pthread_mutex_t *mtx;
  uint64_t *counter;
  long iterations;
};

static void *thread_worker(void *arg) {
  struct thread_ctx *ctx = arg;
  for (long i = 0; i < ctx->iterations; i++) {
    pthread_mutex_lock(ctx->mtx);
    (*ctx->counter)++;
    pthread_mutex_unlock(ctx->mtx);
  }
  return (NULL);
}

static int cmd_thread_stress(int argc, char **argv) {
  if (argc < 4) {
    fprintf(stderr, "usage: thread-stress <threads> <iterations>\n");
    return (2);
  }

  long nthreads = strtol(argv[2], NULL, 10);
  long iters = strtol(argv[3], NULL, 10);
  if (nthreads <= 0 || iters <= 0) {
    fprintf(stderr, "invalid args\n");
    return (2);
  }

  pthread_mutex_t mtx;
  pthread_mutex_init(&mtx, NULL);
  uint64_t counter = 0;
  struct thread_ctx ctx = {&mtx, &counter, iters};
  pthread_t *tids = calloc((size_t)nthreads, sizeof(pthread_t));
  if (tids == NULL) {
    perror("calloc");
    return (1);
  }

  for (long i = 0; i < nthreads; i++) {
    if (pthread_create(&tids[i], NULL, thread_worker, &ctx) != 0) {
      perror("pthread_create");
      free(tids);
      return (1);
    }
  }

  for (long i = 0; i < nthreads; i++)
    pthread_join(tids[i], NULL);

  pthread_mutex_destroy(&mtx);
  free(tids);

  printf("subphase=thread-stress rc=0 hash=%016llx threads=%ld iters=%ld\n",
         (unsigned long long)counter, nthreads, iters);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* fork-stress                                                                */
/* -------------------------------------------------------------------------- */
static int cmd_fork_stress(int argc, char **argv) {
  if (argc < 3) {
    fprintf(stderr, "usage: fork-stress <count>\n");
    return (2);
  }

  long count = strtol(argv[2], NULL, 10);
  if (count <= 0 || count > 256) {
    fprintf(stderr, "invalid count\n");
    return (2);
  }

  for (long i = 0; i < count; i++) {
    pid_t pid = fork();
    if (pid < 0) {
      perror("fork");
      return (1);
    }
    if (pid == 0) {
      uint64_t h = 1469598103934665603ULL;
      hash_update_u64(&h, (uint64_t)i);
      hash_update_u64(&h, (uint64_t)getpid());
      hash_update_u64(&h, (uint64_t)getppid());
      printf("fork-stress.child idx=%ld hash=%016llx\n", i,
             (unsigned long long)h);
      _exit(0);
    } else {
      int status;
      if (waitpid(pid, &status, 0) != pid)
        printf("fork-stress.child-result idx=%ld pid=%d rc=%d\n", i, (int)pid,
               errno);
      else
        printf("fork-stress.child-result idx=%ld pid=%d rc=%d\n", i, (int)pid,
               WIFEXITED(status) ? WEXITSTATUS(status) : -1);
    }
  }

  printf("subphase=fork-stress rc=0 count=%ld\n", count);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* final-hash                                                                 */
/* -------------------------------------------------------------------------- */
static int cmd_final_hash(int argc, char **argv) {
  (void)argc;
  (void)argv;
  struct timespec ts;
  uint64_t h = 1469598103934665603ULL;

  if (clock_gettime(CLOCK_MONOTONIC, &ts) == 0) {
    hash_update_u64(&h, (uint64_t)ts.tv_sec);
    hash_update_u64(&h, (uint64_t)ts.tv_nsec);
  }
  hash_update_u64(&h, rdtsc());
  printf("subphase=final-hash rc=0 hash=%016llx\n", (unsigned long long)h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* concurrent-proc-read                                                       */
/* -------------------------------------------------------------------------- */
static volatile sig_atomic_t child_exit_flag;

static void child_sigterm_handler(int sig) {
  (void)sig;
  child_exit_flag = 1;
}

static int cmd_concurrent_proc_read(int argc, char **argv) {
  (void)argc;
  (void)argv;

  pid_t children[3];
  uint64_t h;
  int rc;
  const char *proc_files[] = {"stat", "syscall", "wchan",  "stack",
                              "maps", "smaps",   "status", "fdinfo/0"};

  h = 1469598103934665603ULL;
  rc = 0;

  for (int c = 0; c < 3; c++) {
    pid_t pid = fork();
    if (pid < 0) {
      rc = errno;
      children[c] = -1;
    } else if (pid == 0) {
      struct sigaction sa;
      memset(&sa, 0, sizeof(sa));
      sa.sa_handler = child_sigterm_handler;
      sigemptyset(&sa.sa_mask);
      sigaction(SIGTERM, &sa, NULL);
      child_exit_flag = 0;
      for (long i = 0; i < 50000000 && !child_exit_flag; i++) {
        volatile long x = i * (c + 1);
        (void)x;
      }
      _exit(0);
    } else {
      children[c] = pid;
    }
  }

  for (int r = 0; r < 30; r++) {
    for (int c = 0; c < 3; c++) {
      if (children[c] < 0)
        continue;
      for (size_t f = 0; f < sizeof(proc_files) / sizeof(proc_files[0]); f++) {
        char path[128];
        snprintf(path, sizeof(path), "/proc/%d/%s", (int)children[c],
                 proc_files[f]);
        uint64_t fh;
        size_t sz;
        if (hash_file_contents(path, &fh, &sz) == 0) {
          hash_update_u64(&h, fh);
        } else {
          hash_update_int(&h, errno);
        }
      }
    }
  }

  for (int c = 0; c < 3; c++) {
    if (children[c] < 0)
      continue;
    kill(children[c], SIGTERM);
    waitpid(children[c], NULL, 0);
  }

  print_result("concurrent-proc-read", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* execve-stress                                                              */
/* -------------------------------------------------------------------------- */
static int cmd_execve_stress(int argc, char **argv) {
  if (argc < 3) {
    fprintf(stderr, "usage: execve-stress <count>\n");
    return (2);
  }

  long count = strtol(argv[2], NULL, 10);
  if (count <= 0 || count > 256) {
    fprintf(stderr, "invalid count\n");
    return (2);
  }

  uint64_t h = 1469598103934665603ULL;
  char *args[] = {"/bin/true", NULL};
  char *env[] = {NULL};

  for (long i = 0; i < count; i++) {
    pid_t pid = fork();
    if (pid < 0) {
      hash_update_int(&h, errno);
    } else if (pid == 0) {
      execve("/bin/true", args, env);
      _exit(127);
    } else {
      int status;
      if (waitpid(pid, &status, 0) == pid) {
        hash_update_int(&h, WIFEXITED(status) ? WEXITSTATUS(status) : -1);
      } else {
        hash_update_int(&h, errno);
      }
    }
  }

  print_result("execve-stress", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* seccomp-load                                                               */
/* -------------------------------------------------------------------------- */
#ifndef __NR_seccomp
#define __NR_seccomp 317
#endif

static int cmd_seccomp_load(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;

  /* Simple BPF: allow all */
  struct {
    uint16_t code;
    uint8_t jt;
    uint8_t jf;
    uint32_t k;
  } insn[] = {
      {0x20, 0, 0, 0},          /* ld arch */
      {0x15, 0, 1, 0xc000003e}, /* jeq AUDIT_ARCH_X86_64 */
      {0x06, 0, 0, 0x7fff0000}, /* ret ALLOW */
      {0x06, 0, 0, 0x7fff0000}, /* ret ALLOW */
  };
  struct {
    uint16_t len;
    void *filter;
  } prog = {sizeof(insn) / sizeof(insn[0]), insn};

  if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0) {
    hash_update_int(&h, 1);
  } else {
    hash_update_int(&h, errno);
    rc = errno;
  }

  if (syscall(__NR_seccomp, 1, 0, &prog) == 0) {
    hash_update_int(&h, 2);
  } else {
    hash_update_int(&h, errno);
    rc = errno;
  }

  print_result("seccomp-load", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* clone-all-ns                                                               */
/* -------------------------------------------------------------------------- */
static int child_stack[4096];

static int clone_child_fn(void *arg) {
  (void)arg;
  _exit(0);
}

static int cmd_clone_all_ns(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;

  int flags = CLONE_NEWNET | CLONE_NEWNS | CLONE_NEWPID | CLONE_NEWUSER |
              CLONE_NEWIPC | CLONE_NEWUTS | CLONE_NEWCGROUP | SIGCHLD;

  pid_t pid = clone(clone_child_fn,
                    child_stack + sizeof(child_stack) / sizeof(child_stack[0]),
                    flags, NULL);
  if (pid < 0) {
    rc = errno;
    hash_update_int(&h, errno);
  } else {
    hash_update_u64(&h, (uint64_t)pid);
    waitpid(pid, NULL, 0);
  }

  print_result("clone-all-ns", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* posix-timer                                                                */
/* -------------------------------------------------------------------------- */
static volatile sig_atomic_t timer_fired_count;

static void timer_handler(union sigval sv) {
  (void)sv;
  timer_fired_count++;
}

static int cmd_posix_timer(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;

  pid_t spin_pid = fork();
  if (spin_pid == 0) {
    for (long i = 0; i < 200000000; i++) {
      volatile long x = i * i;
      (void)x;
    }
    _exit(0);
  }

  timer_t timerid;
  struct sigevent sev = {0};
  sev.sigev_notify = SIGEV_THREAD;
  sev.sigev_value.sival_ptr = &timerid;
  sev.sigev_notify_function = timer_handler;

  if (timer_create(CLOCK_MONOTONIC, &sev, &timerid) == 0) {
    struct itimerspec its = {{0, 1000000}, {0, 500000}};
    timer_settime(timerid, 0, &its, NULL);

    for (int i = 0; i < 10000000; i++) {
      volatile int x = i;
      (void)x;
    }

    its.it_value.tv_sec = 0;
    its.it_value.tv_nsec = 0;
    timer_settime(timerid, 0, &its, NULL);
    timer_delete(timerid);
    hash_update_int(&h, timer_fired_count);
  } else {
    rc = errno;
    hash_update_int(&h, errno);
  }

  if (spin_pid > 0) {
    kill(spin_pid, SIGTERM);
    waitpid(spin_pid, NULL, 0);
  }

  print_result("posix-timer", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* unix-server                                                                */
/* -------------------------------------------------------------------------- */
static int cmd_unix_server(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;
  const char *path = "/tmp/chaos-probe-unix.sock";

  unlink(path);
  int fd = socket(AF_UNIX, SOCK_STREAM, 0);
  if (fd < 0) {
    print_result("unix-server", errno, h);
    return (0);
  }

  struct sockaddr_un addr = {0};
  addr.sun_family = AF_UNIX;
  strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);

  if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) == 0 &&
      listen(fd, 4) == 0) {
    for (int c = 0; c < 3; c++) {
      pid_t pid = fork();
      if (pid == 0) {
        int conn = socket(AF_UNIX, SOCK_STREAM, 0);
        if (conn >= 0) {
          if (connect(conn, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
            char msg[32];
            snprintf(msg, sizeof(msg), "client-%d", c);
            send(conn, msg, strlen(msg), 0);
          }
          close(conn);
        }
        _exit(0);
      }
    }

    for (int c = 0; c < 3; c++) {
      int acc = accept(fd, NULL, NULL);
      if (acc >= 0) {
        char buf[64];
        ssize_t n = recv(acc, buf, sizeof(buf), 0);
        if (n > 0)
          hash_update(&h, buf, (size_t)n);
        else
          hash_update_int(&h, errno);
        close(acc);
      } else {
        hash_update_int(&h, errno);
        rc = errno;
      }
    }

    for (int c = 0; c < 3; c++)
      wait(NULL);
  } else {
    rc = errno;
    hash_update_int(&h, errno);
  }

  close(fd);
  unlink(path);
  print_result("unix-server", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* inotify-watch                                                              */
/* -------------------------------------------------------------------------- */
static int cmd_inotify_watch(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;
  const char *watch_path = "/tmp/chaos-inotify-test";

  rmdir(watch_path);
  mkdir(watch_path, 0755);

  int fd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
  if (fd < 0) {
    rc = errno;
    hash_update_int(&h, errno);
  } else {
    int wd = inotify_add_watch(fd, watch_path,
                               IN_CREATE | IN_MODIFY | IN_DELETE | IN_ATTRIB);
    if (wd < 0) {
      rc = errno;
      hash_update_int(&h, errno);
    } else {
      char fpath[256];
      snprintf(fpath, sizeof(fpath), "%s/testfile", watch_path);
      int f = open(fpath, O_CREAT | O_WRONLY, 0644);
      if (f >= 0) {
        write(f, "x", 1);
        fchmod(f, 0600);
        close(f);
      }
      unlink(fpath);

      char evbuf[4096];
      ssize_t n;
      while ((n = read(fd, evbuf, sizeof(evbuf))) > 0)
        hash_update(&h, evbuf, (size_t)n);
      if (n < 0 && errno != EAGAIN)
        hash_update_int(&h, errno);

      inotify_rm_watch(fd, wd);
    }
    close(fd);
  }

  rmdir(watch_path);
  print_result("inotify-watch", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* posix-ipc                                                                  */
/* -------------------------------------------------------------------------- */
static int cmd_posix_ipc(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;

  /* shm */
  int shm_fd = shm_open("/chaos_shm", O_CREAT | O_RDWR, 0600);
  if (shm_fd >= 0) {
    ftruncate(shm_fd, 4096);
    void *p = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, shm_fd, 0);
    if (p != MAP_FAILED) {
      memset(p, 0xAB, 4096);
      hash_update(&h, p, 4096);
      munmap(p, 4096);
    } else {
      hash_update_int(&h, errno);
    }
    close(shm_fd);
    shm_unlink("/chaos_shm");
  } else {
    rc = errno;
    hash_update_int(&h, errno);
  }

  /* mq */
  struct mq_attr attr = {0, 10, 256, 0, {0, 0, 0, 0}};
  mqd_t mq = mq_open("/chaos_mq", O_CREAT | O_RDWR, 0600, &attr);
  if (mq >= 0) {
    char msg[] = "mq-test-msg";
    if (mq_send(mq, msg, sizeof(msg), 0) == 0) {
      char buf[256];
      unsigned prio;
      ssize_t n = mq_receive(mq, buf, sizeof(buf), &prio);
      if (n >= 0)
        hash_update(&h, buf, (size_t)n);
      else
        hash_update_int(&h, errno);
    } else {
      hash_update_int(&h, errno);
    }
    mq_close(mq);
    mq_unlink("/chaos_mq");
  } else {
    hash_update_int(&h, errno);
  }

  /* semaphore */
  sem_t sem;
  if (sem_init(&sem, 1, 1) == 0) {
    sem_wait(&sem);
    sem_post(&sem);
    sem_destroy(&sem);
    hash_update_int(&h, 1);
  } else {
    hash_update_int(&h, errno);
  }

  print_result("posix-ipc", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* fcntl-locks                                                                */
/* -------------------------------------------------------------------------- */
static int cmd_fcntl_locks(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;
  const char *path = "/tmp/chaos-fcntl-lock";

  int fd = open(path, O_CREAT | O_RDWR, 0644);
  if (fd < 0) {
    print_result("fcntl-locks", errno, h);
    return (0);
  }

  struct flock fl = {0};
  fl.l_type = F_WRLCK;
  fl.l_whence = SEEK_SET;
  fl.l_start = 0;
  fl.l_len = 4096;

  if (fcntl(fd, F_SETLK, &fl) == 0) {
    hash_update_int(&h, 1);

    struct flock fl2 = {0};
    fl2.l_type = F_RDLCK;
    fl2.l_whence = SEEK_SET;
    fl2.l_start = 0;
    fl2.l_len = 4096;
    fcntl(fd, F_GETLK, &fl2);
    hash_update_int(&h, fl2.l_type);

    pid_t pid = fork();
    if (pid == 0) {
      struct flock fl3 = {0};
      fl3.l_type = F_WRLCK;
      fl3.l_whence = SEEK_SET;
      fl3.l_start = 0;
      fl3.l_len = 4096;
      int r = fcntl(fd, F_SETLK, &fl3);
      printf("fcntl-locks.child rc=%d\n", r);
      _exit(0);
    } else {
      waitpid(pid, NULL, 0);
    }

    fl.l_type = F_UNLCK;
    fcntl(fd, F_SETLK, &fl);
  } else {
    rc = errno;
    hash_update_int(&h, errno);
  }

  close(fd);
  unlink(path);
  print_result("fcntl-locks", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* mremap-pages                                                               */
/* -------------------------------------------------------------------------- */
static int cmd_mremap_pages(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;

  void *p = mmap(NULL, 4096, PROT_READ | PROT_WRITE,
                 MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
  if (p == MAP_FAILED) {
    print_result("mremap-pages", errno, h);
    return (0);
  }

  memset(p, 0xCD, 4096);

  void *p2 = mremap(p, 4096, 8192, MREMAP_MAYMOVE);
  if (p2 != MAP_FAILED) {
    memset(p2, 0xEF, 8192);
    hash_update(&h, p2, 8192);

    void *p3 = mremap(p2, 8192, 4096, MREMAP_MAYMOVE);
    if (p3 != MAP_FAILED) {
      hash_update(&h, p3, 4096);
      munmap(p3, 4096);
    } else {
      hash_update_int(&h, errno);
      munmap(p2, 8192);
    }
  } else {
    rc = errno;
    hash_update_int(&h, errno);
    munmap(p, 4096);
  }

  print_result("mremap-pages", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* brk-heap                                                                   */
/* -------------------------------------------------------------------------- */
static int cmd_brk_heap(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;

  void *base = sbrk(0);
  hash_update_u64(&h, (uint64_t)(uintptr_t)base);

  for (int i = 0; i < 32; i++) {
    void *p = sbrk(4096);
    hash_update_u64(&h, (uint64_t)(uintptr_t)p);
  }
  for (int i = 0; i < 32; i++) {
    void *p = sbrk(-4096);
    hash_update_u64(&h, (uint64_t)(uintptr_t)p);
  }

  print_result("brk-heap", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* getdents-proc                                                              */
/* -------------------------------------------------------------------------- */
#ifndef __NR_getdents64
#define __NR_getdents64 217
#endif

struct linux_dirent64 {
  uint64_t d_ino;
  int64_t d_off;
  unsigned short d_reclen;
  unsigned char d_type;
  char d_name[];
};

static int cmd_getdents_proc(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;

  int fd = open("/proc", O_RDONLY | O_CLOEXEC | O_DIRECTORY);
  if (fd < 0) {
    print_result("getdents-proc", errno, h);
    return (0);
  }

  char buf[8192];
  ssize_t n;
  while ((n = syscall(__NR_getdents64, fd, buf, sizeof(buf))) > 0)
    hash_update(&h, buf, (size_t)n);
  if (n < 0)
    hash_update_int(&h, errno);

  close(fd);
  print_result("getdents-proc", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* perf-io-uring                                                              */
/* -------------------------------------------------------------------------- */
#ifndef __NR_perf_event_open
#define __NR_perf_event_open 298
#endif
#ifndef __NR_io_uring_setup
#define __NR_io_uring_setup 425
#endif

struct perf_event_attr_fallback {
  uint32_t type;
  uint32_t size;
  uint64_t config;
  union {
    uint64_t sample_period;
    uint64_t sample_freq;
  };
  uint64_t sample_type;
  uint64_t read_format;
  uint64_t flags;
  uint32_t wakeup_events;
  uint32_t bp_type;
  uint64_t reserved[2];
};

struct io_uring_params_fallback {
  uint32_t sq_entries;
  uint32_t cq_entries;
  uint32_t flags;
  uint32_t sq_thread_cpu;
  uint32_t sq_thread_idle;
  uint32_t features;
  uint32_t wq_fd;
  uint32_t resv[3];
  struct {
    uint64_t off;
    uint32_t ring_entries;
    uint32_t pad;
  } sq_off;
  struct {
    uint64_t off;
    uint32_t ring_entries;
    uint32_t pad;
  } cq_off;
};

static int cmd_perf_io_uring(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;

  struct perf_event_attr_fallback attr = {0};
  attr.type = 0; /* PERF_TYPE_HARDWARE */
  attr.size = sizeof(attr);
  attr.config = 1; /* PERF_COUNT_HW_INSTRUCTIONS */
  attr.flags = 1;  /* disabled bit */

  int pfd = syscall(__NR_perf_event_open, &attr, -1, 0, -1, 0);
  if (pfd >= 0) {
    hash_update_int(&h, 1);
    char rbuf[8];
    read(pfd, rbuf, sizeof(rbuf));
    close(pfd);
  } else {
    hash_update_int(&h, errno);
  }

  struct io_uring_params_fallback params = {0};
  int uring_fd = syscall(__NR_io_uring_setup, 8, &params);
  if (uring_fd >= 0) {
    hash_update_int(&h, 2);
    close(uring_fd);
  } else {
    hash_update_int(&h, errno);
  }

  print_result("perf-io-uring", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* signal-storm                                                               */
/* -------------------------------------------------------------------------- */
static volatile sig_atomic_t sig_counts[3];

static void storm_handler(int sig) {
  if (sig == SIGUSR1)
    sig_counts[0]++;
  else if (sig == SIGUSR2)
    sig_counts[1]++;
  else if (sig == SIGALRM)
    sig_counts[2]++;
}

static int cmd_signal_storm(int argc, char **argv) {
  (void)argc;
  (void)argv;

  uint64_t h = 1469598103934665603ULL;
  int rc = 0;

  pid_t pid = fork();
  if (pid == 0) {
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = storm_handler;
    sigemptyset(&sa.sa_mask);
    sigaction(SIGUSR1, &sa, NULL);
    sigaction(SIGUSR2, &sa, NULL);
    sigaction(SIGALRM, &sa, NULL);

    for (int i = 0; i < 10000000; i++) {
      volatile int x = i;
      (void)x;
    }

    printf("signal-storm.counts usr1=%d usr2=%d alrm=%d\n", sig_counts[0],
           sig_counts[1], sig_counts[2]);
    _exit(0);
  } else if (pid > 0) {
    for (int i = 0; i < 50; i++) {
      kill(pid, SIGUSR1);
      kill(pid, SIGUSR2);
      kill(pid, SIGALRM);
    }
    waitpid(pid, NULL, 0);
  } else {
    rc = errno;
    hash_update_int(&h, errno);
  }

  print_result("signal-storm", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* epoll-storm                                                                */
/* -------------------------------------------------------------------------- */
static int cmd_epoll_storm(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  int efd;
  int pipes[64][2];
  struct epoll_event ev;
  struct epoll_event events[64];
  int nfds;
  char c;
  int i;

  h = 1469598103934665603ULL;
  rc = 0;

  for (i = 0; i < 64; i++) {
    if (pipe(pipes[i]) < 0) {
      rc = errno;
      break;
    }
  }

  efd = epoll_create1(EPOLL_CLOEXEC);
  if (efd < 0) {
    rc = errno;
  } else {
    for (i = 0; i < 64; i++) {
      ev.events = EPOLLIN;
      ev.data.u32 = (uint32_t)i;
      epoll_ctl(efd, EPOLL_CTL_ADD, pipes[i][0], &ev);
    }

    c = 'x';
    for (i = 0; i < 64; i++)
      write(pipes[i][1], &c, 1);

    nfds = epoll_wait(efd, events, 64, 0);
    hash_update_int(&h, nfds);
    for (i = 0; i < nfds; i++) {
      hash_update_u64(&h, events[i].data.u32);
      hash_update_u64(&h, events[i].events);
    }
    close(efd);
  }

  for (i = 0; i < 64; i++) {
    close(pipes[i][0]);
    close(pipes[i][1]);
  }

  print_result("epoll-storm", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* socket-wakeup                                                              */
/* -------------------------------------------------------------------------- */
static int cmd_socket_wakeup(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  int listen_fd;
  struct sockaddr_un addr;
  const char *path;
  pid_t pids[8];
  int conn;
  char msg[32];
  int i;

  h = 1469598103934665603ULL;
  rc = 0;
  path = "/tmp/chaos-sock-wakeup.sock";
  unlink(path);

  listen_fd = socket(AF_UNIX, SOCK_STREAM, 0);
  if (listen_fd < 0) {
    print_result("socket-wakeup", errno, h);
    return (0);
  }

  memset(&addr, 0, sizeof(addr));
  addr.sun_family = AF_UNIX;
  strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);

  if (bind(listen_fd, (struct sockaddr *)&addr, sizeof(addr)) < 0 ||
      listen(listen_fd, 8) < 0) {
    rc = errno;
    hash_update_int(&h, errno);
    close(listen_fd);
    unlink(path);
    print_result("socket-wakeup", rc, h);
    return (0);
  }

  for (i = 0; i < 8; i++) {
    pids[i] = fork();
    if (pids[i] == 0) {
      int acc = accept(listen_fd, NULL, NULL);
      if (acc >= 0) {
        char buf[64];
        ssize_t n = read(acc, buf, sizeof(buf));
        if (n > 0)
          hash_update(&h, buf, (size_t)n);
        close(acc);
      }
      _exit(0);
    }
  }

  for (i = 0; i < 8; i++) {
    conn = socket(AF_UNIX, SOCK_STREAM, 0);
    if (conn >= 0) {
      if (connect(conn, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
        snprintf(msg, sizeof(msg), "conn-%d", i);
        write(conn, msg, strlen(msg));
      }
      close(conn);
    }
  }

  for (i = 0; i < 8; i++)
    waitpid(pids[i], NULL, 0);

  close(listen_fd);
  unlink(path);
  print_result("socket-wakeup", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* sigurg-storm                                                               */
/* -------------------------------------------------------------------------- */
static int cmd_sigurg_storm(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  pid_t pid;
  volatile long count;
  long i;
  int j;

  h = 1469598103934665603ULL;
  pid = fork();
  if (pid == 0) {
    count = 0;
    for (i = 0; i < 100000000; i++)
      count++;
    _exit(0);
  }

  for (j = 0; j < 100; j++)
    kill(pid, SIGURG);
  kill(pid, SIGTERM);
  waitpid(pid, NULL, 0);

  print_result("sigurg-storm", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* timer-create-destroy                                                       */
/* -------------------------------------------------------------------------- */
static int cmd_timer_create_destroy(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  int i;
  timer_t timerid;
  struct sigevent sev;
  struct itimerspec its;

  h = 1469598103934665603ULL;
  rc = 0;

  for (i = 0; i < 100; i++) {
    memset(&sev, 0, sizeof(sev));
    sev.sigev_notify = SIGEV_NONE;

    if (timer_create(CLOCK_MONOTONIC, &sev, &timerid) == 0) {
      its.it_interval.tv_sec = 0;
      its.it_interval.tv_nsec = 1000;
      its.it_value.tv_sec = 0;
      its.it_value.tv_nsec = 1000;
      timer_settime(timerid, 0, &its, NULL);
      timer_delete(timerid);
      hash_update_int(&h, i);
    } else {
      hash_update_int(&h, errno);
      rc = errno;
    }
  }

  print_result("timer-create-destroy", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* proc-race                                                                  */
/* -------------------------------------------------------------------------- */
static int cmd_proc_race(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  pid_t pid;
  char path[128];
  uint64_t fh;
  size_t sz;
  int i;
  pid_t p;

  h = 1469598103934665603ULL;
  pid = fork();
  if (pid == 0) {
    for (i = 0; i < 100; i++) {
      p = fork();
      if (p == 0)
        _exit(0);
      waitpid(p, NULL, 0);
    }
    _exit(0);
  }

  for (i = 0; i < 200; i++) {
    snprintf(path, sizeof(path), "/proc/%d/stat", (int)pid);
    if (hash_file_contents(path, &fh, &sz) == 0)
      hash_update_u64(&h, fh);
    else
      hash_update_int(&h, errno);
  }

  waitpid(pid, NULL, 0);
  print_result("proc-race", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* file-race                                                                  */
/* -------------------------------------------------------------------------- */
static int cmd_file_race(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  const char *dir;
  pid_t pids[4];
  char path[256];
  char path2[256];
  int fd;
  int c;
  int i;
  uint64_t dh;

  h = 1469598103934665603ULL;
  dir = "/tmp/chaos-file-race";
  mkdir(dir, 0755);

  for (c = 0; c < 4; c++) {
    pids[c] = fork();
    if (pids[c] == 0) {
      for (i = 0; i < 50; i++) {
        snprintf(path, sizeof(path), "%s/f-%d-%d", dir, c, i);
        snprintf(path2, sizeof(path2), "%s/f-%d-%d-renamed", dir, c, i);
        fd = open(path, O_CREAT | O_WRONLY, 0644);
        if (fd >= 0) {
          write(fd, "x", 1);
          close(fd);
          rename(path, path2);
          unlink(path2);
        }
      }
      _exit(0);
    }
  }

  for (c = 0; c < 4; c++)
    waitpid(pids[c], NULL, 0);

  if (hash_dir_entries(dir, &dh) == 0)
    hash_update_u64(&h, dh);

  rmdir(dir);
  print_result("file-race", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* mmap-stress                                                                */
/* -------------------------------------------------------------------------- */
static int cmd_mmap_stress(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  void *regions[1024];
  int i;

  h = 1469598103934665603ULL;

  for (i = 0; i < 1024; i++) {
    regions[i] = mmap(NULL, 4096, PROT_READ | PROT_WRITE,
                      MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (regions[i] != MAP_FAILED)
      memset(regions[i], (char)i, 4096);
  }

  for (i = 0; i < 1024; i++) {
    if (regions[i] != MAP_FAILED) {
      hash_update(&h, regions[i], 16);
      munmap(regions[i], 4096);
    }
  }

  print_result("mmap-stress", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* mount-stress                                                               */
/* -------------------------------------------------------------------------- */
static int cmd_mount_stress(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  const char *dir;
  char subdir[256];
  int rc;
  int i;
  int fd;

  h = 1469598103934665603ULL;
  dir = "/tmp/chaos-mount-stress";
  mkdir(dir, 0755);
  rc = 0;

  for (i = 0; i < 32; i++) {
    snprintf(subdir, sizeof(subdir), "%s/m-%d", dir, i);
    mkdir(subdir, 0755);
    if (mount("none", subdir, "tmpfs", 0, "size=1M") == 0) {
      fd = open(subdir, O_RDONLY | O_DIRECTORY);
      if (fd >= 0)
        close(fd);
      if (umount(subdir) != 0)
        rc = errno;
    } else {
      rc = errno;
    }
    rmdir(subdir);
  }

  rmdir(dir);
  print_result("mount-stress", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* clone-exec                                                                 */
/* -------------------------------------------------------------------------- */
static int cmd_clone_exec(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  pid_t pid;
  int i;

  h = 1469598103934665603ULL;

  for (i = 0; i < 32; i++) {
    pid = clone(clone_child_fn,
                child_stack + sizeof(child_stack) / sizeof(child_stack[0]),
                CLONE_NEWPID | CLONE_NEWNS | SIGCHLD, NULL);
    if (pid < 0) {
      hash_update_int(&h, errno);
    } else {
      hash_update_u64(&h, (uint64_t)pid);
      waitpid(pid, NULL, 0);
    }
  }

  print_result("clone-exec", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* cgroup-procs                                                               */
/* -------------------------------------------------------------------------- */
static int cmd_cgroup_procs(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  int i;
  uint64_t fh;
  size_t sz;
  pid_t p;

  h = 1469598103934665603ULL;
  rc = 0;

  for (i = 0; i < 50; i++) {
    if (hash_file_contents("/sys/fs/cgroup/cgroup.procs", &fh, &sz) == 0)
      hash_update_u64(&h, fh);
    else
      hash_update_int(&h, errno);

    p = fork();
    if (p == 0)
      _exit(0);
    if (p > 0)
      waitpid(p, NULL, 0);
  }

  print_result("cgroup-procs", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* fd-table                                                                   */
/* -------------------------------------------------------------------------- */
static int cmd_fd_table(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int fds[4096];
  int i;

  h = 1469598103934665603ULL;

  for (i = 0; i < 4096; i++) {
    fds[i] = open("/dev/null", O_RDONLY);
    if (fds[i] < 0) {
      hash_update_int(&h, errno);
      break;
    }
    hash_update_int(&h, fds[i]);
  }

  for (i = 0; i < 4096; i++) {
    if (fds[i] >= 0)
      close(fds[i]);
  }

  print_result("fd-table", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* pipe-flood                                                                 */
/* -------------------------------------------------------------------------- */
static int cmd_pipe_flood(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int p[2];
  pid_t pid;
  char buf[4096];
  ssize_t n;
  int i;

  h = 1469598103934665603ULL;

  if (pipe(p) < 0) {
    print_result("pipe-flood", errno, h);
    return (0);
  }

  pid = fork();
  if (pid == 0) {
    close(p[0]);
    memset(buf, 'x', sizeof(buf));
    for (i = 0; i < 256; i++)
      write(p[1], buf, sizeof(buf));
    close(p[1]);
    _exit(0);
  }

  close(p[1]);
  while ((n = read(p[0], buf, sizeof(buf))) > 0)
    hash_update(&h, buf, (size_t)n);
  close(p[0]);
  waitpid(pid, NULL, 0);

  print_result("pipe-flood", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* unix-dgram-flood                                                           */
/* -------------------------------------------------------------------------- */
static int cmd_unix_dgram_flood(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int sv[2];
  pid_t pid;
  char buf[256];
  ssize_t n;
  int i;
  char msg[256];

  h = 1469598103934665603ULL;

  if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) < 0) {
    print_result("unix-dgram-flood", errno, h);
    return (0);
  }

  pid = fork();
  if (pid == 0) {
    close(sv[0]);
    while ((n = recv(sv[1], buf, sizeof(buf), 0)) > 0)
      hash_update(&h, buf, (size_t)n);
    close(sv[1]);
    _exit(0);
  }

  close(sv[1]);
  memset(msg, 'y', sizeof(msg));
  for (i = 0; i < 1000; i++)
    send(sv[0], msg, sizeof(msg), 0);
  close(sv[0]);
  waitpid(pid, NULL, 0);

  print_result("unix-dgram-flood", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* signal-pending                                                             */
/* -------------------------------------------------------------------------- */
static int cmd_signal_pending(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  sigset_t set;
  sigset_t old;
  sigset_t pending;
  int i;

  h = 1469598103934665603ULL;

  sigemptyset(&set);
  sigaddset(&set, SIGUSR1);
  sigprocmask(SIG_BLOCK, &set, &old);

  for (i = 0; i < 50; i++)
    raise(SIGUSR1);

  sigpending(&pending);
  hash_update(&h, &pending, sizeof(pending));

  sigprocmask(SIG_UNBLOCK, &set, NULL);

  print_result("signal-pending", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* fork-bomb-light                                                            */
/* -------------------------------------------------------------------------- */
static int cmd_fork_bomb_light(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  pid_t pid;
  int status;
  int i;

  h = 1469598103934665603ULL;

  for (i = 0; i < 64; i++) {
    pid = fork();
    if (pid == 0) {
      _exit(i);
    } else if (pid > 0) {
      waitpid(pid, &status, 0);
      hash_update_int(&h, WEXITSTATUS(status));
    } else {
      hash_update_int(&h, errno);
    }
  }

  print_result("fork-bomb-light", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* ptrace-peek                                                                */
/* -------------------------------------------------------------------------- */
static int cmd_ptrace_peek(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  pid_t pid;
  int status;
  long val;

  h = 1469598103934665603ULL;
  rc = 0;

  pid = fork();
  if (pid == 0) {
    raise(SIGSTOP);
    volatile long x = 42;
    for (long i = 0; i < 1000000; i++)
      x = i;
    _exit(0);
  }

  waitpid(pid, &status, WUNTRACED);

  if (ptrace(PTRACE_ATTACH, pid, NULL, NULL) == 0 ||
      (WIFSTOPPED(status) && WSTOPSIG(status) == SIGSTOP)) {
    val = ptrace(PTRACE_PEEKDATA, pid, &status, NULL);
    hash_update_u64(&h, (uint64_t)val);
    ptrace(PTRACE_CONT, pid, NULL, NULL);
    waitpid(pid, &status, 0);
  } else {
    rc = errno;
    kill(pid, SIGKILL);
    waitpid(pid, NULL, 0);
  }

  print_result("ptrace-peek", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* landlock-rules                                                             */
/* -------------------------------------------------------------------------- */
#ifndef __NR_landlock_create_ruleset
#define __NR_landlock_create_ruleset 444
#endif

struct landlock_ruleset_attr_fallback {
  uint64_t handled_access_fs;
};

static int cmd_landlock_rules(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  struct landlock_ruleset_attr_fallback attr;
  int ruleset_fd;

  h = 1469598103934665603ULL;
  rc = 0;

  memset(&attr, 0, sizeof(attr));
  attr.handled_access_fs = 0xFFFFFFFFFFFFFFFFULL;

  ruleset_fd = syscall(__NR_landlock_create_ruleset, &attr, sizeof(attr), 0);
  if (ruleset_fd >= 0) {
    hash_update_int(&h, ruleset_fd);
    close(ruleset_fd);
  } else {
    hash_update_int(&h, errno);
    rc = errno;
  }

  print_result("landlock-rules", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* userfaultfd                                                                */
/* -------------------------------------------------------------------------- */
#ifndef __NR_userfaultfd
#define __NR_userfaultfd 323
#endif

static int cmd_userfaultfd(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  int fd;

  h = 1469598103934665603ULL;
  rc = 0;

  fd = syscall(__NR_userfaultfd, O_CLOEXEC | O_NONBLOCK);
  if (fd >= 0) {
    hash_update_int(&h, fd);
    close(fd);
  } else {
    hash_update_int(&h, errno);
    rc = errno;
  }

  print_result("userfaultfd", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* process-vm                                                                 */
/* -------------------------------------------------------------------------- */
#ifndef __NR_process_vm_readv
#define __NR_process_vm_readv 310
#endif

static int cmd_process_vm(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  char data[64];
  pid_t pid;
  struct iovec local;
  struct iovec remote;
  ssize_t n;
  volatile char *p;
  long i;

  h = 1469598103934665603ULL;
  rc = 0;

  memset(data, 0, sizeof(data));
  strcpy(data, "process-vm-test-data");

  pid = fork();
  if (pid == 0) {
    p = data;
    for (i = 0; i < 1000000; i++)
      p[i % sizeof(data)] = (char)i;
    _exit(0);
  }

  local.iov_base = data;
  local.iov_len = sizeof(data);
  remote.iov_base = data;
  remote.iov_len = sizeof(data);

  n = syscall(__NR_process_vm_readv, pid, &local, 1, &remote, 1, 0);
  if (n >= 0)
    hash_update_u64(&h, (uint64_t)n);
  else
    hash_update_int(&h, errno);

  kill(pid, SIGTERM);
  waitpid(pid, NULL, 0);

  print_result("process-vm", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* futex-storm                                                                */
/* -------------------------------------------------------------------------- */
#ifndef __NR_futex
#define __NR_futex 202
#endif
#ifndef FUTEX_WAIT
#define FUTEX_WAIT 0
#endif
#ifndef FUTEX_WAKE
#define FUTEX_WAKE 1
#endif

static int cmd_futex_storm(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  uint32_t futex_var;
  int i;

  h = 1469598103934665603ULL;
  futex_var = 0;

  for (i = 0; i < 1000; i++) {
    futex_var = (uint32_t)(i + 1);
    /*
     * FUTEX_WAIT with a mismatched expected value returns EAGAIN
     * immediately without sleeping.  This exercises the futex path
     * deterministically without blocking.
     */
    syscall(__NR_futex, &futex_var, FUTEX_WAIT, (uint32_t)i, NULL, NULL, 0);
    syscall(__NR_futex, &futex_var, FUTEX_WAKE, 1, NULL, NULL, 0);
    hash_update_int(&h, i);
  }

  print_result("futex-storm", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* rtnetlink                                                                  */
/* -------------------------------------------------------------------------- */
static int cmd_rtnetlink(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  int fd;
  struct sockaddr_nl sa;
  struct {
    struct nlmsghdr nlh;
    struct ifinfomsg ifm;
  } req;
  char buf[8192];
  ssize_t n;

  h = 1469598103934665603ULL;
  rc = 0;

  fd = socket(AF_NETLINK, SOCK_DGRAM, NETLINK_ROUTE);
  if (fd < 0) {
    print_result("rtnetlink", errno, h);
    return (0);
  }

  memset(&req, 0, sizeof(req));
  req.nlh.nlmsg_len = sizeof(req);
  req.nlh.nlmsg_type = RTM_GETLINK;
  req.nlh.nlmsg_flags = NLM_F_REQUEST | NLM_F_DUMP;
  req.nlh.nlmsg_seq = 1;
  req.ifm.ifi_family = AF_UNSPEC;

  memset(&sa, 0, sizeof(sa));
  sa.nl_family = AF_NETLINK;

  if (sendto(fd, &req, sizeof(req), 0, (struct sockaddr *)&sa, sizeof(sa)) >=
      0) {
    while ((n = recv(fd, buf, sizeof(buf), 0)) > 0) {
      struct nlmsghdr *nlh = (struct nlmsghdr *)buf;
      ssize_t left = n;

      hash_update(&h, buf, (size_t)n);
      for (; NLMSG_OK(nlh, left); nlh = NLMSG_NEXT(nlh, left)) {
        if (nlh->nlmsg_type == NLMSG_DONE)
          goto rtnetlink_done;
      }
    }
  } else {
    rc = errno;
  }
rtnetlink_done:

  close(fd);
  print_result("rtnetlink", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* fanotify-watch                                                             */
/* -------------------------------------------------------------------------- */
#ifndef __NR_fanotify_init
#define __NR_fanotify_init 300
#endif
#ifndef __NR_fanotify_mark
#define __NR_fanotify_mark 301
#endif

static int cmd_fanotify_watch(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  int fd;
  int f;
  char evbuf[4096];
  ssize_t n;

  h = 1469598103934665603ULL;
  rc = 0;

  fd = syscall(__NR_fanotify_init, 0, 0);
  if (fd >= 0) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags >= 0)
      fcntl(fd, F_SETFL, flags | O_NONBLOCK);
    syscall(__NR_fanotify_mark, fd, 0x01, 0x02, AT_FDCWD, "/tmp");

    f = open("/tmp/chaos-fanotify-test", O_CREAT | O_RDONLY, 0644);
    if (f >= 0)
      close(f);
    unlink("/tmp/chaos-fanotify-test");

    n = read(fd, evbuf, sizeof(evbuf));
    if (n > 0)
      hash_update(&h, evbuf, (size_t)n);
    else
      hash_update_int(&h, errno);

    close(fd);
  } else {
    rc = errno;
    hash_update_int(&h, errno);
  }

  print_result("fanotify-watch", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* open-path                                                                  */
/* -------------------------------------------------------------------------- */
static int cmd_open_path(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int fd;
  int fd2;

  h = 1469598103934665603ULL;

  fd = open("/proc/self", O_RDONLY | O_DIRECTORY | O_PATH);
  if (fd >= 0) {
    fd2 = openat(fd, "exe", O_PATH);
    if (fd2 >= 0) {
      hash_update_int(&h, fd2);
      close(fd2);
    } else {
      hash_update_int(&h, errno);
    }
    close(fd);
  } else {
    hash_update_int(&h, errno);
  }

  print_result("open-path", 0, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* statx-call                                                                 */
/* -------------------------------------------------------------------------- */
#ifndef __NR_statx
#define __NR_statx 332
#endif

static int cmd_statx_call(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  struct statx stx;

  h = 1469598103934665603ULL;
  memset(&stx, 0, sizeof(stx));

  rc = syscall(__NR_statx, AT_FDCWD, "/proc/self/exe", AT_SYMLINK_NOFOLLOW,
               STATX_ALL, &stx);
  if (rc == 0)
    hash_update(&h, &stx, sizeof(stx));
  else
    hash_update_int(&h, errno);

  print_result("statx-call", rc == 0 ? 0 : errno, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* sched-rt                                                                   */
/* -------------------------------------------------------------------------- */
static int cmd_sched_rt(int argc, char **argv) {
  (void)argc;
  (void)argv;
  uint64_t h;
  int rc;
  struct sched_param sp;
  int old_policy;
  int new_policy;

  h = 1469598103934665603ULL;
  rc = 0;

  old_policy = sched_getscheduler(0);
  hash_update_int(&h, old_policy);

  sp.sched_priority = 1;
  if (sched_setscheduler(0, SCHED_FIFO, &sp) == 0) {
    new_policy = sched_getscheduler(0);
    hash_update_int(&h, new_policy);
    sp.sched_priority = 0;
    sched_setscheduler(0, SCHED_OTHER, &sp);
  } else {
    rc = errno;
    hash_update_int(&h, errno);
  }

  print_result("sched-rt", rc, h);
  return (0);
}

/* -------------------------------------------------------------------------- */
/* updated main                                                               */
/* -------------------------------------------------------------------------- */

static void usage(void) {
  fprintf(stderr, "usage: chaos_probe <command> [args...]\n"
                  "commands:\n"
                  "  entropy <subphase>\n"
                  "  timers\n"
                  "  memory <subphase> <pages> <iters>\n"
                  "  proc <path>\n"
                  "  sysfs <path>\n"
                  "  sched <subphase> [arg]\n"
                  "  signals <subphase>\n"
                  "  pollables <subphase>\n"
                  "  sockets <subphase>\n"
                  "  namespaces <subphase>\n"
                  "  cgroups <subphase>\n"
                  "  cpuid\n"
                  "  syscalls <subphase>\n"
                  "  thread-stress <threads> <iterations>\n"
                  "  fork-stress <count>\n"
                  "  concurrent-proc-read\n"
                  "  execve-stress <count>\n"
                  "  seccomp-load\n"
                  "  clone-all-ns\n"
                  "  posix-timer\n"
                  "  unix-server\n"
                  "  inotify-watch\n"
                  "  posix-ipc\n"
                  "  fcntl-locks\n"
                  "  mremap-pages\n"
                  "  brk-heap\n"
                  "  getdents-proc\n"
                  "  perf-io-uring\n"
                  "  signal-storm\n"
                  "  epoll-storm\n"
                  "  socket-wakeup\n"
                  "  sigurg-storm\n"
                  "  timer-create-destroy\n"
                  "  proc-race\n"
                  "  file-race\n"
                  "  mmap-stress\n"
                  "  mount-stress\n"
                  "  clone-exec\n"
                  "  cgroup-procs\n"
                  "  fd-table\n"
                  "  pipe-flood\n"
                  "  unix-dgram-flood\n"
                  "  signal-pending\n"
                  "  fork-bomb-light\n"
                  "  ptrace-peek\n"
                  "  landlock-rules\n"
                  "  userfaultfd\n"
                  "  process-vm\n"
                  "  futex-storm\n"
                  "  rtnetlink\n"
                  "  fanotify-watch\n"
                  "  open-path\n"
                  "  statx-call\n"
                  "  sched-rt\n"
                  "  final-hash\n");
}

int main(int argc, char **argv) {
  if (argc < 2) {
    usage();
    return (2);
  }

  const char *cmd = argv[1];

  if (strcmp(cmd, "entropy") == 0)
    return (cmd_entropy(argc, argv));
  if (strcmp(cmd, "timers") == 0)
    return (cmd_timers(argc, argv));
  if (strcmp(cmd, "memory") == 0)
    return (cmd_memory(argc, argv));
  if (strcmp(cmd, "proc") == 0)
    return (cmd_proc(argc, argv));
  if (strcmp(cmd, "sysfs") == 0)
    return (cmd_sysfs(argc, argv));
  if (strcmp(cmd, "sched") == 0)
    return (cmd_sched(argc, argv));
  if (strcmp(cmd, "signals") == 0)
    return (cmd_signals(argc, argv));
  if (strcmp(cmd, "pollables") == 0)
    return (cmd_pollables(argc, argv));
  if (strcmp(cmd, "sockets") == 0)
    return (cmd_sockets(argc, argv));
  if (strcmp(cmd, "namespaces") == 0)
    return (cmd_namespaces(argc, argv));
  if (strcmp(cmd, "cgroups") == 0)
    return (cmd_cgroups(argc, argv));
  if (strcmp(cmd, "cpuid") == 0)
    return (cmd_cpuid(argc, argv));
  if (strcmp(cmd, "syscalls") == 0)
    return (cmd_syscalls(argc, argv));
  if (strcmp(cmd, "thread-stress") == 0)
    return (cmd_thread_stress(argc, argv));
  if (strcmp(cmd, "fork-stress") == 0)
    return (cmd_fork_stress(argc, argv));
  if (strcmp(cmd, "concurrent-proc-read") == 0)
    return (cmd_concurrent_proc_read(argc, argv));
  if (strcmp(cmd, "execve-stress") == 0)
    return (cmd_execve_stress(argc, argv));
  if (strcmp(cmd, "seccomp-load") == 0)
    return (cmd_seccomp_load(argc, argv));
  if (strcmp(cmd, "clone-all-ns") == 0)
    return (cmd_clone_all_ns(argc, argv));
  if (strcmp(cmd, "posix-timer") == 0)
    return (cmd_posix_timer(argc, argv));
  if (strcmp(cmd, "unix-server") == 0)
    return (cmd_unix_server(argc, argv));
  if (strcmp(cmd, "inotify-watch") == 0)
    return (cmd_inotify_watch(argc, argv));
  if (strcmp(cmd, "posix-ipc") == 0)
    return (cmd_posix_ipc(argc, argv));
  if (strcmp(cmd, "fcntl-locks") == 0)
    return (cmd_fcntl_locks(argc, argv));
  if (strcmp(cmd, "mremap-pages") == 0)
    return (cmd_mremap_pages(argc, argv));
  if (strcmp(cmd, "brk-heap") == 0)
    return (cmd_brk_heap(argc, argv));
  if (strcmp(cmd, "getdents-proc") == 0)
    return (cmd_getdents_proc(argc, argv));
  if (strcmp(cmd, "perf-io-uring") == 0)
    return (cmd_perf_io_uring(argc, argv));
  if (strcmp(cmd, "signal-storm") == 0)
    return (cmd_signal_storm(argc, argv));
  if (strcmp(cmd, "epoll-storm") == 0)
    return (cmd_epoll_storm(argc, argv));
  if (strcmp(cmd, "socket-wakeup") == 0)
    return (cmd_socket_wakeup(argc, argv));
  if (strcmp(cmd, "sigurg-storm") == 0)
    return (cmd_sigurg_storm(argc, argv));
  if (strcmp(cmd, "timer-create-destroy") == 0)
    return (cmd_timer_create_destroy(argc, argv));
  if (strcmp(cmd, "proc-race") == 0)
    return (cmd_proc_race(argc, argv));
  if (strcmp(cmd, "file-race") == 0)
    return (cmd_file_race(argc, argv));
  if (strcmp(cmd, "mmap-stress") == 0)
    return (cmd_mmap_stress(argc, argv));
  if (strcmp(cmd, "mount-stress") == 0)
    return (cmd_mount_stress(argc, argv));
  if (strcmp(cmd, "clone-exec") == 0)
    return (cmd_clone_exec(argc, argv));
  if (strcmp(cmd, "cgroup-procs") == 0)
    return (cmd_cgroup_procs(argc, argv));
  if (strcmp(cmd, "fd-table") == 0)
    return (cmd_fd_table(argc, argv));
  if (strcmp(cmd, "pipe-flood") == 0)
    return (cmd_pipe_flood(argc, argv));
  if (strcmp(cmd, "unix-dgram-flood") == 0)
    return (cmd_unix_dgram_flood(argc, argv));
  if (strcmp(cmd, "signal-pending") == 0)
    return (cmd_signal_pending(argc, argv));
  if (strcmp(cmd, "fork-bomb-light") == 0)
    return (cmd_fork_bomb_light(argc, argv));
  if (strcmp(cmd, "ptrace-peek") == 0)
    return (cmd_ptrace_peek(argc, argv));
  if (strcmp(cmd, "landlock-rules") == 0)
    return (cmd_landlock_rules(argc, argv));
  if (strcmp(cmd, "userfaultfd") == 0)
    return (cmd_userfaultfd(argc, argv));
  if (strcmp(cmd, "process-vm") == 0)
    return (cmd_process_vm(argc, argv));
  if (strcmp(cmd, "futex-storm") == 0)
    return (cmd_futex_storm(argc, argv));
  if (strcmp(cmd, "rtnetlink") == 0)
    return (cmd_rtnetlink(argc, argv));
  if (strcmp(cmd, "fanotify-watch") == 0)
    return (cmd_fanotify_watch(argc, argv));
  if (strcmp(cmd, "open-path") == 0)
    return (cmd_open_path(argc, argv));
  if (strcmp(cmd, "statx-call") == 0)
    return (cmd_statx_call(argc, argv));
  if (strcmp(cmd, "sched-rt") == 0)
    return (cmd_sched_rt(argc, argv));
  if (strcmp(cmd, "final-hash") == 0)
    return (cmd_final_hash(argc, argv));

  fprintf(stderr, "unknown command: %s\n", cmd);
  usage();
  return (2);
}
