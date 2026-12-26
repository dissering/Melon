
import time, os, sys
from utils import *

kernel_archs = [ 'arm', 'arm64', 'x86' ]

kernel_dirs = [ "linux", "asm", "asm-generic", "mtd" ]

kCppUndefinedMacro = "<<<undefined>>>"

kernel_known_macros = {
    "__KERNEL__": kCppUndefinedMacro,
    "__KERNEL_STRICT_NAMES":"1",
    "__CHECKER__": kCppUndefinedMacro,
    "__CHECK_ENDIAN__": kCppUndefinedMacro,
    "CONFIG_64BIT": "__LP64__",
    "CONFIG_X86_32": "__i386__",
    "__EXPORTED_HEADERS__": "1",
    "__HAVE_BUILTIN_BSWAP16__": "1",
    "__HAVE_BUILTIN_BSWAP32__": "1",
    "__HAVE_BUILTIN_BSWAP64__": "1",
    "__kernel_old_timeval": "1",
    }

kernel_remove_config_macros = True

kernel_default_arch_macros = {
    "arm": {"__ARMEB__": kCppUndefinedMacro, "__ARM_EABI__": "1"},
    "arm64": {},
    "x86": {},
    }

kernel_arch_token_replacements = {
    "arm": {},
    "arm64": {},
    "x86": {},
    }

kernel_token_replacements = {
    "__unused": "__linux_unused",
    "private": "__linux_private",
    "virtual": "__linux_virtual",
    "msqid_ds": "__kernel_legacy_msqid_ds",
    "semid_ds": "__kernel_legacy_semid_ds",
    "shmid_ds": "__kernel_legacy_shmid_ds",
    "ipc_perm": "__kernel_legacy_ipc_perm",
    "semun": "__kernel_legacy_semun",
    "_NSIG": "_KERNEL__NSIG",
    "NSIG": "_KERNEL_NSIG",
    "SIGRTMIN": "__SIGRTMIN",
    "SIGRTMAX": "__SIGRTMAX",
    "udphdr": "__kernel_udphdr",
    "__attribute_const__": "__attribute__((__const__))",
    "__kernel_sockaddr_storage": "sockaddr_storage",
    "__kernel_old_timeval": "timeval",
    }


kernel_struct_replacements = set(
        [
          "epoll_event",
          "flock",
          "flock64",
          "in_addr",
          "ip_mreq_source",
          "ip_msfilter",
        ]
    )


kernel_known_generic_statics = set(
        [
          "ipt_get_target",
          "ip6t_get_target",
          "__swab16",
          "__swab32",
          "__swab64",
          "__swab16p",
          "__swab32p",
          "__swab64p",
          "__swab16s",
          "__swab32s",
          "__swab64s",
          "__swahw32",
          "__swahb32",
          "__swahw32p",
          "__swahb32p",
          "__swahw32s",
          "__swahb32s",
          "__fswahw32",
          "__fswahb32",
        ]
    )

kernel_disclaimer = """\
/****************************************************************************
 ****************************************************************************
 ***
 ***   This header was automatically generated from a Linux kernel header
 ***   of the same name, to make information necessary for userspace to
 ***   call into the kernel available to libc.  It contains only constants,
 ***   structures, and macros generated from the original header, and thus,
 ***   contains no copyrightable information.
 ***
 ***   To edit the content of this header, modify the corresponding
 ***   source file (e.g. under external/kernel-headers/original/) then
 ***   run bionic/libc/kernel/tools/update_all.py
 ***
 ***   Any manual change here will be lost the next time this script will
 ***   be run. You've been warned!
 ***
 ****************************************************************************
 ****************************************************************************/
"""
