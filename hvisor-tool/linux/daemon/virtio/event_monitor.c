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
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <stdlib.h>
#include <unistd.h>

#include "event_monitor.h"
#include "hvisor.h"
#include "log.h"

static int epoll_fd = -1;
static int stop_pipe[2];
static int events_num;
static pthread_t emonitor_tid;
#define MAX_EVENTS MAX_DEVS
static struct hvisor_event *events[MAX_EVENTS];
static pthread_mutex_t event_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t event_done = PTHREAD_COND_INITIALIZER;
static uint64_t next_event_id;

static struct hvisor_event *find_event_locked(uint64_t id) {
    for (int i = 0; i < events_num; i++)
        if (events[i] && events[i]->id == id)
            return events[i];
    return NULL;
}

static void *epoll_loop(void *arg) {
    (void)arg;
    struct epoll_event ready[MAX_EVENTS];
    int ret;
    for (;;) {
        ret = epoll_wait(epoll_fd, ready, MAX_EVENTS, -1);
        if (ret < 0) {
            if (errno == EINTR)
                continue;
            log_error("epoll_wait failed, errno is %d", errno);
            break;
        }
        for (int i = 0; i < ret; ++i) {
            if (ready[i].data.u64 == 0)
                return NULL;
            // A queued event can outlive its registration and the fd can
            // be reused. Look up the registration ID and pin it for dispatch.
            pthread_mutex_lock(&event_lock);
            struct hvisor_event *hevent = find_event_locked(ready[i].data.u64);
            if (!hevent) {
                pthread_mutex_unlock(&event_lock);
                continue;
            }
            hevent->active++;
            pthread_mutex_unlock(&event_lock);

            hevent->handler(hevent->fd, ready[i].events, hevent->param);

            pthread_mutex_lock(&event_lock);
            hevent->active--;
            if (hevent->active == 0)
                pthread_cond_broadcast(&event_done);
            pthread_mutex_unlock(&event_lock);
        }
    }
    return NULL;
}

struct hvisor_event *add_event(int fd, int epoll_type,
                               void (*handler)(int, int, void *), void *param) {
    struct hvisor_event *hevent;
    struct epoll_event eevent;
    int ret;
    if (fd < 0 || handler == NULL) {
        log_error("invalid fd or handler");
        return NULL;
    }
    hevent = calloc(1, sizeof(struct hvisor_event));
    if (!hevent) {
        log_error("failed to allocate event for fd %d", fd);
        return NULL;
    }
    hevent->handler = handler;
    hevent->param = param;
    hevent->fd = fd;
    hevent->epoll_type = epoll_type;
    hevent->active = 0;

    pthread_mutex_lock(&event_lock);
    int slot = -1;
    for (int i = 0; i < MAX_EVENTS; i++) {
        if (!events[i]) {
            slot = i;
            break;
        }
    }
    if (slot < 0) {
        pthread_mutex_unlock(&event_lock);
        log_error("events are full");
        free(hevent);
        return NULL;
    }
    hevent->id = ++next_event_id;
    eevent.events = epoll_type;
    eevent.data.u64 = hevent->id;
    ret = epoll_ctl(epoll_fd, EPOLL_CTL_ADD, hevent->fd, &eevent);
    if (ret < 0) {
        pthread_mutex_unlock(&event_lock);
        log_error("epoll_ctl failed, errno is %d", errno);
        free(hevent);
        return NULL;
    }
    events[slot] = hevent;
    if (slot >= events_num)
        events_num = slot + 1;
    pthread_mutex_unlock(&event_lock);
    return hevent;
}

// Create a thread monitoring events.
int initialize_event_monitor() {
    epoll_fd = epoll_create1(EPOLL_CLOEXEC);
    if (epoll_fd < 0) {
        log_error("epoll_create1 failed, errno is %d", errno);
        return -1;
    }
    if (pipe2(stop_pipe, O_CLOEXEC) < 0) {
        log_error("failed to create event monitor stop pipe, errno is %d",
                  errno);
        goto close_epoll;
    }
    // Closing the write end wakes epoll_wait with EPOLLHUP on registration 0.
    struct epoll_event stop = {.events = EPOLLIN, .data.u64 = 0};
    if (epoll_ctl(epoll_fd, EPOLL_CTL_ADD, stop_pipe[0], &stop) < 0) {
        log_error("failed to register event monitor stop pipe, errno is %d",
                  errno);
        goto close_pipe;
    }
    int ret = pthread_create(&emonitor_tid, NULL, epoll_loop, NULL);
    if (ret != 0) {
        log_error("failed to start event monitor, error is %d", ret);
        goto close_pipe;
    }
    cpu_set_t cpuset;
    CPU_ZERO(&cpuset);
    if (sched_getaffinity(0, sizeof(cpu_set_t), &cpuset) == 0) {
        int last_cpu = -1;
        for (int i = CPU_SETSIZE - 1; i >= 1; i--) {
            if (CPU_ISSET(i, &cpuset)) {
                last_cpu = i;
                break;
            }
        }

        if (last_cpu != -1) {
            cpu_set_t set;
            CPU_ZERO(&set);
            CPU_SET(last_cpu, &set);
            if (pthread_setaffinity_np(emonitor_tid, sizeof(cpu_set_t), &set) !=
                0) {
                log_warn("failed to set epoll_loop thread to cpu %d", last_cpu);
            } else {
                log_info("epoll_loop thread set to cpu %d", last_cpu);
            }
        } else {
            log_warn("No available CPU other than CPU0");
        }
    } else {
        log_warn("failed to get cpu affinity: %d", errno);
    }
    return 0;

close_pipe:
    close(stop_pipe[0]);
    close(stop_pipe[1]);
close_epoll:
    close(epoll_fd);
    epoll_fd = -1;
    return -1;
}

int rearm_event(const struct hvisor_event *hevent) {
    struct epoll_event event = {
        .events = hevent->epoll_type,
        .data.u64 = hevent->id,
    };
    if (epoll_ctl(epoll_fd, EPOLL_CTL_MOD, hevent->fd, &event) < 0) {
        log_error("failed to rearm fd %d, errno is %d", hevent->fd, errno);
        return -1;
    }
    return 0;
}

void remove_event(struct hvisor_event *hevent) {
    if (!hevent)
        return;

    pthread_mutex_lock(&event_lock);
    for (int i = 0; i < events_num; i++) {
        if (events[i] == hevent) {
            events[i] = NULL;
            while (events_num > 0 && events[events_num - 1] == NULL)
                events_num--;
            // A handler already running may still rearm the registration.
            while (hevent->active > 0)
                pthread_cond_wait(&event_done, &event_lock);
            epoll_ctl(epoll_fd, EPOLL_CTL_DEL, hevent->fd, NULL);
            pthread_mutex_unlock(&event_lock);
            return;
        }
    }
    pthread_mutex_unlock(&event_lock);
}

void destroy_event_monitor() {
    if (epoll_fd < 0)
        return;
    close(stop_pipe[1]);
    pthread_join(emonitor_tid, NULL);
    close(stop_pipe[0]);
    close(epoll_fd);
    epoll_fd = -1;
    for (int i = 0; i < events_num; i++)
        events[i] = NULL;
    events_num = 0;
}
