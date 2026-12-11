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

#include "virtio_console.h"
#include "log.h"
#include "virtio.h"
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <termios.h>

static ConsoleDev *init_console_dev() {
    ConsoleDev *dev = calloc(1, sizeof(*dev));
    if (!dev)
        return NULL;
    if (pthread_mutex_init(&dev->rx_lock, NULL) != 0) {
        free(dev);
        return NULL;
    }
    dev->config.cols = 80;
    dev->config.rows = 25;
    dev->master_fd = -1;
    dev->slave_keepalive_fd = -1;
    return dev;
}

static void virtio_console_event_handler(int fd, int epoll_type, void *param) {
    VirtIODevice *vdev = (VirtIODevice *)param;
    ConsoleDev *dev = (ConsoleDev *)vdev->dev;
    VirtQueue *vq = &vdev->vqs[CONSOLE_QUEUE_RX];
    if (fd != dev->master_fd ||
        !(epoll_type & (EPOLLIN | EPOLLERR | EPOLLHUP))) {
        log_error("Invalid console event");
        return;
    }
    if (dev->master_fd < 0 || vdev->type != VirtioTConsole) {
        log_error("console event handler should not be called");
        return;
    }
    pthread_mutex_lock(&dev->rx_lock);
    if (!dev->rx_ready) {
        pthread_mutex_unlock(&dev->rx_lock);
        return;
    }

    bool completed = false;
    // Bound one callback so queue stop can acquire rx_lock under load.
    for (unsigned int left = vq->num; left && !virtqueue_is_empty(vq); left--) {
        struct iovec *iov = NULL;
        uint16_t idx;
        int n = process_descriptor_chain(vq, &idx, &iov, NULL, 0, false);
        if (n < 1) {
            log_error("process_descriptor_chain failed");
            free(iov);
            dev->rx_ready = false;
            break;
        }
        ssize_t len;
        do {
            len = readv(fd, iov, n);
        } while (len < 0 && errno == EINTR);
        // A zero-capacity chain completes without consuming any PTY input.
        if (len == 0) {
            while (n > 0 && iov[n - 1].iov_len == 0)
                n--;
        }
        if (len < 0 || (len == 0 && n > 0)) {
            if (len == 0) {
                log_warn("Console PTY read returned no data");
                dev->rx_ready = false;
            } else if ((errno != EAGAIN && errno != EWOULDBLOCK) ||
                       (epoll_type & (EPOLLERR | EPOLLHUP))) {
                log_warn("Failed to read from console, errno is %d", errno);
                dev->rx_ready = false;
            }
            vq->last_avail_idx--;
            free(iov);
            break;
        }
        update_used_ring(vq, idx, len);
        completed = true;
        free(iov);
    }
    if (completed)
        virtio_inject_irq(vq);
    // Wait for another guest kick if the queue ran out of buffers or RX failed.
    if (dev->rx_ready && !virtqueue_is_empty(vq))
        dev->rx_ready = rearm_event(dev->event) == 0;
    pthread_mutex_unlock(&dev->rx_lock);
}

static int virtio_console_init(VirtIODevice *vdev) {
    ConsoleDev *dev = (ConsoleDev *)vdev->dev;
    int master_fd, slave_fd;
    char *slave_name;
    struct termios term_io;

    master_fd = posix_openpt(O_RDWR | O_NOCTTY);
    if (master_fd < 0) {
        log_error("Failed to open master pty, errno is %d", errno);
        return -1;
    }
    if (grantpt(master_fd) < 0) {
        log_error("Failed to grant pty, errno is %d", errno);
        close(master_fd);
        return -1;
    }
    if (unlockpt(master_fd) < 0) {
        log_error("Failed to unlock pty, errno is %d", errno);
        close(master_fd);
        return -1;
    }
    slave_name = ptsname(master_fd);
    if (slave_name == NULL) {
        log_error("Failed to get slave name, errno is %d", errno);
        close(master_fd);
        return -1;
    }
    log_info("char device redirected to %s", slave_name);
    // Open and keep a slave fd in this process. Without a slave peer,
    // master poll/epoll keeps reporting EPOLLHUP and can cause busy loops.
    slave_fd = open(slave_name, O_RDWR);
    if (slave_fd < 0) {
        log_error("Failed to open slave pty, errno is %d", errno);
        close(master_fd);
        return -1;
    }

    // Disable line discipline to prevent the TTY
    // from echoing the characters sent from the master back to the master.
    dev->master_fd = master_fd;
    dev->slave_keepalive_fd = slave_fd;
    if (tcgetattr(slave_fd, &term_io) < 0) {
        log_error("Failed to read console PTY settings, errno is %d", errno);
        return -1;
    }
    cfmakeraw(&term_io);
    term_io.c_oflag |= ONLCR;
    if (tcsetattr(slave_fd, TCSAFLUSH, &term_io) < 0) {
        log_error("Failed to configure console PTY, errno is %d", errno);
        return -1;
    }

    if (set_nonblocking(dev->master_fd) < 0) {
        log_error("Failed to set nonblocking mode");
        return -1;
    }

    dev->event = add_event(dev->master_fd, EPOLLIN | EPOLLONESHOT,
                           virtio_console_event_handler, vdev);

    if (dev->event == NULL) {
        log_error("Can't register console event");
        return -1;
    }

    return 0;
}

static int virtio_console_rxq_notify_handler(VirtIODevice *vdev,
                                             VirtQueue *vq) {
    log_debug("%s", __func__);
    ConsoleDev *dev = (ConsoleDev *)vdev->dev;
    pthread_mutex_lock(&dev->rx_lock);
    int ret = 0;
    if (vq->ready && !virtqueue_is_empty(vq)) {
        ret = rearm_event(dev->event);
        dev->rx_ready = ret == 0;
    }
    pthread_mutex_unlock(&dev->rx_lock);
    return ret;
}

static void virtq_tx_handle_one_request(ConsoleDev *dev, VirtQueue *vq) {
    int n;
    uint16_t idx;
    ssize_t len;
    struct iovec *iov = NULL;
    if (dev->master_fd < 0) {
        log_error("Console master fd is not ready");
        return;
    }

    n = process_descriptor_chain(vq, &idx, &iov, NULL, 0, false);

    if (n < 1) {
        return;
    }

    len = writev(dev->master_fd, iov, n);
    if (len < 0) {
        log_error("Failed to write to console, errno is %d", errno);
    }
    update_used_ring(vq, idx, 0);
    free(iov);
}

static int virtio_console_txq_notify_handler(VirtIODevice *vdev,
                                             VirtQueue *vq) {
    log_debug("%s", __func__);
    while (!virtqueue_is_empty(vq)) {
        virtqueue_disable_notify(vq);
        while (!virtqueue_is_empty(vq)) {
            virtq_tx_handle_one_request(vdev->dev, vq);
        }
        virtqueue_enable_notify(vq);
    }
    virtio_inject_irq(vq);
    return 0;
}

static void virtio_console_set_queue_ready(VirtIODevice *vdev, VirtQueue *vq,
                                           uint8_t ready) {
    if (vq->vq_idx != CONSOLE_QUEUE_RX) {
        vq->ready = ready;
        return;
    }

    ConsoleDev *dev = vdev->dev;
    pthread_mutex_lock(&dev->rx_lock);
    vq->ready = ready;
    if (!ready)
        dev->rx_ready = false;
    pthread_mutex_unlock(&dev->rx_lock);
}

static void virtio_console_reset(VirtIODevice *vdev) {
    virtio_console_set_queue_ready(vdev, &vdev->vqs[CONSOLE_QUEUE_RX], 0);
}

static void virtio_console_close(VirtIODevice *vdev) {
    if (!vdev)
        return;

    ConsoleDev *dev = vdev->dev;
    if (dev) {
        /* Unregister before closing the fd so epoll cannot dispatch it. */
        if (dev->event) {
            remove_event(dev->event);
            free(dev->event);
            dev->event = NULL;
        }
        if (dev->master_fd >= 0)
            close(dev->master_fd);
        if (dev->slave_keepalive_fd >= 0)
            close(dev->slave_keepalive_fd);
        pthread_mutex_destroy(&dev->rx_lock);
        free(dev);
        vdev->dev = NULL;
    }
    free(vdev->vqs);
    vdev->vqs = NULL;
    free(vdev);
}

static int virtio_console_do_init(VirtIODevice *vdev,
                                  const VirtioDeviceParams *params) {
    (void)params;
    vdev->dev = init_console_dev();
    if (!vdev->dev)
        return -ENOMEM;
    return virtio_console_init(vdev);
}

const struct virtio_device_ops virtio_console_ops = {
    .type = VirtioTConsole,
    .features = CONSOLE_SUPPORTED_FEATURES,
    .num_queues = CONSOLE_MAX_QUEUES,
    .queue_max_size = VIRTQUEUE_CONSOLE_MAX_SIZE,
    .init = virtio_console_do_init,
    .close = virtio_console_close,
    .reset = virtio_console_reset,
    .set_queue_ready = virtio_console_set_queue_ready,
    .notify_handlers =
        {
            [CONSOLE_QUEUE_RX] = virtio_console_rxq_notify_handler,
            [CONSOLE_QUEUE_TX] = virtio_console_txq_notify_handler,
        },
};

static int virtio_console_parse_params(const cJSON *json,
                                       VirtioDeviceParams *out) {
    (void)json;
    memset(out, 0, sizeof(*out));
    return 0;
}

static void virtio_console_free_params(VirtioDeviceParams *params) {
    (void)params;
}

const struct virtio_config_ops virtio_console_config_ops = {
    .parse = virtio_console_parse_params,
    .free = virtio_console_free_params,
};
