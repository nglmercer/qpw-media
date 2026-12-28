// Three anonymous mappings stand in for a camera's queue of padded frames.
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <stdarg.h>
#include <stddef.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>

enum { COUNT = 3, FULL = (1 << COUNT) - 1, LENGTH = 4096 };
static unsigned char *buffers[COUNT];
static int device = -1;
static int streaming, fail_open;
static unsigned maps, stopped, polls, queued, dequeues, enqueues;

void *__real_mmap(void *, size_t, int, int, int, off_t);
int __real_munmap(void *, size_t);
int __real_poll(struct pollfd *, nfds_t, int);

void *__wrap_mmap(void *addr, size_t len, int prot, int flags, int fd, off_t offset) {
    if (device == -1 || fd != device)
        return __real_mmap(addr, len, prot, flags, fd, offset);
    assert(prot == (PROT_READ | PROT_WRITE) && flags == MAP_SHARED);
    assert(len == LENGTH && offset >= 0 && offset % LENGTH == 0);
    size_t index = offset / LENGTH;
    assert(index < COUNT && !buffers[index]);
    if (fail_open && index == COUNT - 1) {
        errno = ENOMEM;
        return MAP_FAILED;
    }
    buffers[index] = __real_mmap(NULL, len, prot, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    assert(buffers[index] != MAP_FAILED);
    maps++;
    return buffers[index];
}

int __wrap_munmap(void *addr, size_t len) {
    for (int i = 0; i < COUNT; i++) {
        if (buffers[i] && buffers[i] == addr) {
            assert(!streaming && len == LENGTH);
            maps--;
            buffers[i] = NULL;
            break;
        }
    }
    return __real_munmap(addr, len);
}

int __wrap_poll(struct pollfd *p, nfds_t count, int timeout) {
    if (device == -1 || count != 1 || p->fd != device)
        return __real_poll(p, count, timeout);
    assert(streaming && queued == FULL && p->events == POLLIN);
    assert(timeout > 0 && timeout <= 2000);
    if (++polls == 1) {
        errno = EINTR;
        return -1;
    }
    if (polls == 7)
        return 0;
    p->revents = POLLIN;
    return 1;
}

static int dequeue(struct v4l2_buffer *buffer) {
    assert(streaming && queued == FULL);
    if (++dequeues == 1) {
        errno = EAGAIN;
        return -1;
    }
    buffer->index = dequeues % COUNT;
    queued &= ~(1u << buffer->index);
    buffer->length = LENGTH;
    buffer->field = V4L2_FIELD_NONE;
    buffer->flags = dequeues == 3 ? V4L2_BUF_FLAG_ERROR : 0;
    buffer->bytesused = dequeues == 4 ? 23 : 24;
    for (unsigned i = 0; i < 24; i++)
        buffers[buffer->index][i] = i + dequeues;
    return 0;
}

int __wrap_ioctl(int fd, unsigned long request, ...) {
    va_list args;
    va_start(args, request);
    void *arg = va_arg(args, void *);
    va_end(args);
    if (request == VIDIOC_QUERYCAP) {
        struct stat file, null;
        assert(stat("/dev/null", &null) == 0 && fstat(fd, &file) == 0);
        assert(S_ISCHR(file.st_mode) && file.st_rdev == null.st_rdev);
        assert(fcntl(fd, F_GETFL) & O_NONBLOCK);
        device = fd;
        struct v4l2_capability *cap = arg;
        cap->capabilities = V4L2_CAP_DEVICE_CAPS;
        cap->device_caps = V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING | V4L2_CAP_EXT_PIX_FORMAT;
        return 0;
    }

    assert(fd == device);
    switch (request) {
    case VIDIOC_S_FMT: {
        struct v4l2_format *format = arg;
        assert(format->type == V4L2_BUF_TYPE_VIDEO_CAPTURE);
        struct v4l2_pix_format *f = &format->fmt.pix;
        assert(f->width == 640 && f->height == 480 && f->pixelformat == V4L2_PIX_FMT_YUYV);
        assert(f->priv == V4L2_PIX_FMT_PRIV_MAGIC && f->field == V4L2_FIELD_NONE);
        f->width = 4;
        f->height = 2;
        f->sizeimage = 24;
        f->bytesperline = 12;
        return 0;
    }
    case VIDIOC_G_PARM:
    case VIDIOC_S_PARM: {
        struct v4l2_streamparm *params = arg;
        assert(params->type == V4L2_BUF_TYPE_VIDEO_CAPTURE);
        if (request == VIDIOC_G_PARM) {
            params->parm.capture.capability = V4L2_CAP_TIMEPERFRAME;
        } else {
            struct v4l2_fract *interval = &params->parm.capture.timeperframe;
            assert(interval->numerator == 1 && interval->denominator == 30);
            interval->numerator = 1001;
            interval->denominator = 30000;
        }
        return 0;
    }
    case VIDIOC_REQBUFS: {
        struct v4l2_requestbuffers *req = arg;
        assert(req->type == V4L2_BUF_TYPE_VIDEO_CAPTURE);
        assert(req->memory == V4L2_MEMORY_MMAP && req->count == 4);
        req->count = COUNT;
        queued = 0;
        return 0;
    }
    case VIDIOC_QUERYBUF:
    case VIDIOC_QBUF:
    case VIDIOC_DQBUF: {
        struct v4l2_buffer *buffer = arg;
        assert(buffer->type == V4L2_BUF_TYPE_VIDEO_CAPTURE && buffer->memory == V4L2_MEMORY_MMAP);
        if (request == VIDIOC_DQBUF)
            return dequeue(buffer);
        assert(buffer->index < COUNT);
        if (request == VIDIOC_QUERYBUF) {
            buffer->m.offset = buffer->index * LENGTH;
            buffer->length = LENGTH;
        } else {
            unsigned bit = 1u << buffer->index;
            assert(buffers[buffer->index] && !(queued & bit));
            enqueues++;
            queued |= bit;
        }
        return 0;
    }
    case VIDIOC_STREAMON:
    case VIDIOC_STREAMOFF:
        assert(*(unsigned *)arg == V4L2_BUF_TYPE_VIDEO_CAPTURE && queued == FULL);
        if (request == VIDIOC_STREAMON) {
            assert(!streaming);
            streaming = 1;
        } else {
            assert(streaming);
            streaming = 0;
            stopped++;
        }
        return 0;
    default:
        assert(0 && "unexpected V4L2 request");
    }
}

void verify_camera(void) {
    assert(!streaming && !maps && stopped == 1);
    assert(polls == 7 && dequeues == 5 && enqueues == (fail_open ? 9u : 7u));
    assert(fcntl(device, F_GETFD) == -1 && errno == EBADF);
    fail_open = 1;
    device = -1;
}
