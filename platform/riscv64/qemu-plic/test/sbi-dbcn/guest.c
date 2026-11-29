// SPDX-License-Identifier: MulanPSL-2.0

#include <stddef.h>
#include <stdint.h>

#define SBI_EXT_BASE 0x10
#define SBI_PROBE_EXTENSION 3
#define SBI_EXT_DBCN 0x4442434e
#define DBCN_WRITE 0
#define DBCN_READ 1
#define DBCN_WRITE_BYTE 2
#define SBI_ERR_NOT_SUPPORTED (-2)
#define SBI_ERR_INVALID_PARAM (-3)
#define PAGE_SIZE 4096

struct sbi_ret {
  long error;
  unsigned long value;
};

// Keep the entry point first in the raw image and use an aligned guest stack.
__asm__(".section .text.startup.entry, \"ax\"\n"
        ".globl _start\n"
        "_start:\n"
        "lla sp, stack_top\n"
        "call run_tests\n"
        "1: wfi\n"
        "j 1b\n"
        ".previous\n"
        ".section .bss\n"
        ".balign 16\n"
        ".space 4096\n"
        "stack_top:\n"
        ".previous\n");

static _Alignas(PAGE_SIZE) unsigned char buffer[2 * PAGE_SIZE];

static struct sbi_ret sbi_call(unsigned long ext, unsigned long fid,
                               unsigned long arg0, unsigned long arg1,
                               unsigned long arg2) {
  register unsigned long a0 __asm__("a0") = arg0;
  register unsigned long a1 __asm__("a1") = arg1;
  register unsigned long a2 __asm__("a2") = arg2;
  register unsigned long a6 __asm__("a6") = fid;
  register unsigned long a7 __asm__("a7") = ext;

  __asm__ volatile("ecall"
                   : "+r"(a0), "+r"(a1)
                   : "r"(a2), "r"(a6), "r"(a7)
                   : "memory");
  return (struct sbi_ret){(long)a0, a1};
}

static void print(const char *text) {
  for (; *text; ++text)
    sbi_call(SBI_EXT_DBCN, DBCN_WRITE_BYTE, *text, 0, 0);
}

static void expect(const char *name, struct sbi_ret ret, long error,
                   unsigned long value) {
  if (ret.error != error || (error == 0 && ret.value != value)) {
    print("FAIL ");
    print(name);
    print("\n");
    for (;;)
      __asm__ volatile("wfi");
  }
  print("PASS ");
  print(name);
  print("\n");
}

void run_tests(void) {
  struct sbi_ret probe =
      sbi_call(SBI_EXT_BASE, SBI_PROBE_EXTENSION, SBI_EXT_DBCN, 0, 0);
  probe.value = probe.value != 0;
  expect("probe", probe, 0, 1);

  unsigned char *first = &buffer[PAGE_SIZE - 2];
  first[0] = 'A';
  first[1] = 'B';
  first[2] = 'C';
  first[3] = 'D';
  print("cross-page bytes: ");
  struct sbi_ret initial =
      sbi_call(SBI_EXT_DBCN, DBCN_WRITE, 4, (uintptr_t)first, 0);
  struct sbi_ret remaining =
      sbi_call(SBI_EXT_DBCN, DBCN_WRITE, 2, (uintptr_t)(first + 2), 0);
  print("\n");
  expect("cross-page short write", initial, 0, 2);
  expect("cross-page retry", remaining, 0, 2);

  expect("unmapped address", sbi_call(SBI_EXT_DBCN, DBCN_WRITE, 1, 0, 0),
         SBI_ERR_INVALID_PARAM, 0);
  expect("unmapped read", sbi_call(SBI_EXT_DBCN, DBCN_READ, 1, 0, 0),
         SBI_ERR_INVALID_PARAM, 0);
  expect("address overflow",
         sbi_call(SBI_EXT_DBCN, DBCN_WRITE, 4, UINTPTR_MAX - 1, 0),
         SBI_ERR_INVALID_PARAM, 0);
  expect("nonzero address high word",
         sbi_call(SBI_EXT_DBCN, DBCN_WRITE, 1, (uintptr_t)first, 1),
         SBI_ERR_INVALID_PARAM, 0);
  expect("zero-length write", sbi_call(SBI_EXT_DBCN, DBCN_WRITE, 0, 0, 0), 0,
         0);
  expect("unknown function", sbi_call(SBI_EXT_DBCN, 99, 0, 0, 0),
         SBI_ERR_NOT_SUPPORTED, 0);
  print("DBCN regression passed\n");
}
