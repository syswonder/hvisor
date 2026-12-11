// SPDX-License-Identifier: GPL-2.0-only
/**
 * Copyright (c) 2025 Syswonder
 *
 * Syswonder Website:
 *      https://www.syswonder.org
 *
 * Authors:
 *      Guowei Li <2401213322@stu.pku.edu.cn>
 */
#ifndef HVISOR_EVENT_H
#define HVISOR_EVENT_H
#include <stdint.h>
#include <sys/epoll.h>

struct hvisor_event {
    void (*handler)(int, int, void *);
    void *param;
    int fd;
    int epoll_type;
    uint64_t id;
    int active; // Number of dispatcher threads currently in handler
};

int initialize_event_monitor(void);
void destroy_event_monitor();
struct hvisor_event *add_event(int fd, int epoll_type,
                               void (*handler)(int, int, void *), void *param);
int rearm_event(const struct hvisor_event *hevent);
void remove_event(struct hvisor_event *hevent);
#endif // HVISOR_EVENT_H
