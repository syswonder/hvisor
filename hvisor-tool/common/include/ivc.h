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
#ifndef __IVC_H
#define __IVC_H
#include <linux/ioctl.h>
#include <linux/types.h>

#include "def.h"
#include "hvisor_abi.h"

#define HVISOR_HC_IVC_INFO HyperCallCode_HvIvcInfo
#define SIGIVC 40

typedef IvcInfo ivc_info_t;
typedef HvIvcControlTable ivc_cttable_t;
typedef HvIvcUserInfo ivc_uinfo_t;

#define HVISOR_IVC_USER_INFO _IOR('I', 0, ivc_uinfo_t *)

#endif
