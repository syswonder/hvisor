#include "hvisor_abi.h"
#include <stddef.h>
#include <stdio.h>

#define EMIT_SIZE(ty) printf("size:%s=%zu\n", #ty, sizeof(ty))
#define EMIT_OFF(ty, field)                                                    \
  printf("off:%s.%s=%zu\n", #ty, #field, offsetof(ty, field))

int main(void) {
  EMIT_SIZE(HvConfigMemoryRegion);
  EMIT_OFF(HvConfigMemoryRegion, mem_type);
  EMIT_OFF(HvConfigMemoryRegion, physical_start);
  EMIT_OFF(HvConfigMemoryRegion, virtual_start);
  EMIT_OFF(HvConfigMemoryRegion, size);

  EMIT_SIZE(VpciDevType);
  EMIT_SIZE(HvPciDevConfig);
  EMIT_OFF(HvPciDevConfig, v_function);
  EMIT_OFF(HvPciDevConfig, dev_type);

  EMIT_SIZE(HvPciConfig);
  EMIT_OFF(HvPciConfig, bus_range_begin);
  EMIT_OFF(HvPciConfig, domain);

  EMIT_SIZE(HvIvcConfig);
  EMIT_OFF(HvIvcConfig, control_table_ipa);
  EMIT_OFF(HvIvcConfig, max_peers);

  EMIT_SIZE(HvZoneBootMode);
  EMIT_OFF(HvZoneBootMode, multiboot_info_paddr);

  EMIT_SIZE(ZoneInfo);
  EMIT_OFF(ZoneInfo, cpus);
  EMIT_OFF(ZoneInfo, name);
  EMIT_OFF(ZoneInfo, is_err);

  EMIT_SIZE(HvZoneRamRequest);
  EMIT_OFF(HvZoneRamRequest, ipa);
  EMIT_OFF(HvZoneRamRequest, len);
  EMIT_OFF(HvZoneRamRequest, zone_id);
  EMIT_OFF(HvZoneRamRequest, zone_generation);
  EMIT_OFF(HvZoneRamRequest, pa);

  EMIT_SIZE(HvZoneOwnerArgs);
  EMIT_OFF(HvZoneOwnerArgs, zone_generation);

  EMIT_SIZE(Gicv2Config);
  EMIT_SIZE(Gicv3Config);
  EMIT_SIZE(GicConfig);
  EMIT_OFF(GicConfig, tag);
  EMIT_OFF(GicConfig, gicv2);
  EMIT_OFF(GicConfig, gicv3);

  EMIT_SIZE(Uefi);
  EMIT_SIZE(UefiConfig);
  EMIT_OFF(UefiConfig, tag);
  EMIT_OFF(UefiConfig, uefi);

  EMIT_SIZE(Aarch64ArchConfig);
  EMIT_OFF(Aarch64ArchConfig, gic_config);
  EMIT_OFF(Aarch64ArchConfig, uefi_config);

  EMIT_SIZE(Riscv64ArchConfig);
  EMIT_SIZE(Loongarch64ArchConfig);
  EMIT_SIZE(X86_64ArchConfig);
  EMIT_OFF(X86_64ArchConfig, screen_base);

  EMIT_SIZE(Aarch64ZoneConfig);
  EMIT_OFF(Aarch64ZoneConfig, cpus);
  EMIT_OFF(Aarch64ZoneConfig, memory_regions);
  EMIT_OFF(Aarch64ZoneConfig, interrupts_bitmap);
  EMIT_OFF(Aarch64ZoneConfig, ivc_configs);
  EMIT_OFF(Aarch64ZoneConfig, entry_point);
  EMIT_OFF(Aarch64ZoneConfig, arch_config);
  EMIT_OFF(Aarch64ZoneConfig, num_pci_bus);
  EMIT_OFF(Aarch64ZoneConfig, alloc_pci_devs);

  EMIT_SIZE(Riscv64ZoneConfig);
  EMIT_OFF(Riscv64ZoneConfig, arch_config);
  EMIT_OFF(Riscv64ZoneConfig, alloc_pci_devs);

  EMIT_SIZE(Loongarch64ZoneConfig);
  EMIT_OFF(Loongarch64ZoneConfig, arch_config);
  EMIT_OFF(Loongarch64ZoneConfig, alloc_pci_devs);

  EMIT_SIZE(X86_64ZoneConfig);
  EMIT_OFF(X86_64ZoneConfig, arch_config);
  EMIT_OFF(X86_64ZoneConfig, alloc_pci_devs);

  EMIT_SIZE(HvisorDeviceReq);
  EMIT_OFF(HvisorDeviceReq, src_zone);
  EMIT_OFF(HvisorDeviceReq, padding);
  EMIT_SIZE(HvisorDeviceRes);
  EMIT_SIZE(HvVirtioBridge);
  EMIT_OFF(HvVirtioBridge, req_list);
  EMIT_OFF(HvVirtioBridge, res_list);
  EMIT_OFF(HvVirtioBridge, cfg_flags);
  EMIT_OFF(HvVirtioBridge, cfg_values);
  EMIT_OFF(HvVirtioBridge, mmio_addrs);
  EMIT_OFF(HvVirtioBridge, need_wakeup);

  EMIT_SIZE(IvcInfo);
  EMIT_OFF(IvcInfo, ivc_ct_ipas);
  EMIT_OFF(IvcInfo, ivc_ids);
  EMIT_OFF(IvcInfo, ivc_irqs);
  EMIT_SIZE(HvIvcControlTable);
  EMIT_OFF(HvIvcControlTable, ipi_invoke);
  EMIT_SIZE(HvIvcUserInfo);

  EMIT_SIZE(HvIrqLineArgs);
  EMIT_SIZE(HvLoadImageArgs);
  EMIT_SIZE(HvZoneListArgs);
  EMIT_OFF(HvZoneListArgs, zones);

  EMIT_SIZE(HvScmiClockAttr);
  EMIT_SIZE(HvScmiClockRatesInfo);
  EMIT_SIZE(HvScmiClockRateInfo);
  EMIT_SIZE(HvScmiClockRateSetInfo);
  EMIT_SIZE(HvScmiClockConfigInfo);
  EMIT_SIZE(HvScmiClockNameInfo);
  EMIT_SIZE(HvScmiClockArgs);
  EMIT_OFF(HvScmiClockArgs, zone_id);
  EMIT_OFF(HvScmiClockArgs, u);

  EMIT_SIZE(HvScmiResetArgs);
  EMIT_OFF(HvScmiResetArgs, u);

  EMIT_SIZE(HvScmiPowerAttr);
  EMIT_SIZE(HvScmiPowerStateInfo);
  EMIT_SIZE(HvScmiPowerArgs);
  EMIT_OFF(HvScmiPowerArgs, zone_id);
  EMIT_OFF(HvScmiPowerArgs, u);

  return 0;
}
