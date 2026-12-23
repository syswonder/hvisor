// SPDX-License-Identifier: GPL-2.0-only
/**
 * Copyright (c) 2025 Syswonder
 *
 * Syswonder Website:
 *      https://www.syswonder.org
 *
 * Authors:
 *      Guowei Li <2401213322@stu.pku.edu.cn>
 */
#ifndef __HVISOR_H
#define __HVISOR_H
#include <linux/ioctl.h>
#include <linux/types.h>

#include "def.h"
#include "zone_config.h"

#if CONFIG_MAGIC_VERSION != 7
#error "hvisor-tool requires hvisor ABI version 7"
#endif

#define HVISOR_DEVICE "/dev/hvisor"

#define MMAP_SIZE 4096
#define MAX_ZONES CONFIG_MAX_ZONES

#define SIGHVI 10

typedef HvZoneListArgs zone_list_args_t;

#define device_req HvisorDeviceReq
#define device_res HvisorDeviceRes
#define hvisor_irq_line_args HvIrqLineArgs
#define hvisor_load_image_args HvLoadImageArgs
#define hvisor_scmi_clock_args HvScmiClockArgs
#define hvisor_scmi_reset_args HvScmiResetArgs
#define hvisor_scmi_power_args HvScmiPowerArgs

#define HVISOR_INIT_VIRTIO _IO(1, 0) // virtio device init
#define HVISOR_GET_TASK _IO(1, 1)
#define HVISOR_FINISH_REQ _IO(1, 2) // finish one virtio req
#define HVISOR_ZONE_START _IOW(1, 3, zone_config_t *)
#define HVISOR_ZONE_SHUTDOWN _IOW(1, 4, __u64)
#define HVISOR_ZONE_LIST _IOR(1, 5, zone_list_args_t *)
#define HVISOR_CONFIG_CHECK _IOR(1, 6, __u64 *)
#define HVISOR_SET_EVENTFD _IOW(1, 7, int)
#define HVISOR_LOAD_IMAGE _IOW(1, 8, struct hvisor_load_image_args)
#define HVISOR_SET_BOOT_MODE _IOW(1, 9, struct hv_zone_boot_mode *)
#define HVISOR_GET_ECAM_BASE _IOR(1, 10, __u64 *)
#define HVISOR_SCMI_CLOCK_IOCTL _IOWR(1, 32, struct hvisor_scmi_clock_args)
#define HVISOR_SCMI_RESET_IOCTL _IOWR(1, 33, struct hvisor_scmi_reset_args)
#define HVISOR_SCMI_POWER_IOCTL _IOWR(1, 34, struct hvisor_scmi_power_args)

#define hvisor_zone_instance HvZoneInstance
#define hvisor_zone_ram_request HvZoneRamRequest

#define HVISOR_ZONE_RESOLVE_RAM _IOWR(1, 14, struct hvisor_zone_ram_request)
#define HVISOR_ZONE_OWNER_ACTIVE _IOW(1, 17, struct hvisor_zone_instance)

#ifdef __KERNEL__
int hvisor_zone_owner_active(const struct hvisor_zone_instance *owner);
int hvisor_zone_resolve_ram(struct hvisor_zone_ram_request *query);
#endif

#define HVISOR_HC_INIT_VIRTIO HyperCallCode_HvVirtioInit
#define HVISOR_HC_FINISH_REQ HyperCallCode_HvVirtioInjectIrq
#define HVISOR_HC_START_ZONE HyperCallCode_HvZoneStart
#define HVISOR_HC_SHUTDOWN_ZONE HyperCallCode_HvZoneShutdown
#define HVISOR_HC_ZONE_LIST HyperCallCode_HvZoneList
#define HVISOR_HC_CONFIG_CHECK HyperCallCode_HvConfigCheck
#define HVISOR_HC_VIRTIO_PCI HyperCallCode_HvVirtioPCI
#define HVISOR_HC_SET_BOOT_MODE HyperCallCode_HvZoneSetBootMode
#define HVISOR_HC_GET_ECAM_BASE HyperCallCode_HvGetEcamBase
#define HVISOR_HC_ZONE_RESOLVE_RAM HyperCallCode_HvZoneResolveRam
#define HVISOR_HC_ZONE_OWNER_ACTIVE HyperCallCode_HvZoneOwnerActive

#ifdef X86_64
#define HVISOR_HC_GET_VIRTIO_IRQ HyperCallCode_HvVirtioGetIrq
#endif /* X86_64 */

#if defined(LOONGARCH64) || defined(X86_64)
#define HVISOR_DEASSERT_IRQ _IOW(1, 11, struct hvisor_irq_line_args)
#define HVISOR_HC_CLEAR_INJECT_IRQ HyperCallCode_HvClearInjectIrq
#endif

#ifdef LOONGARCH64
#define HVISOR_VIRTIO_WAKEUP_HWI 4 // LoongArch CPUINTC HWI2

static inline __u64 hvisor_call(__u64 code, __u64 arg0, __u64 arg1) {
    register __u64 a0 asm("a0") = code;
    register __u64 a1 asm("a1") = arg0;
    register __u64 a2 asm("a2") = arg1;
    // asm volatile ("hvcl"); // not supported by loongarch gcc now
    // hvcl 0 is 0x002b8000
    __asm__(".word 0x002b8000" : "+r"(a0), "+r"(a1), "+r"(a2));
    return a0;
}
#endif /* LOONGARCH64 */

#endif /* __HVISOR_H */
