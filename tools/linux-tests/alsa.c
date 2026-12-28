// Intercept only the two /dev/null descriptors configured as PCM streams.
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <sound/asound.h>
#include <stdarg.h>
#include <stdint.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

static int capture = -1, playback = -1;
static unsigned reads, writes, polls, prepares, drains, drops;
static unsigned captured_samples, played_samples;

static int fail(int error) {
    errno = error;
    return -1;
}

static void configure(int fd, struct snd_pcm_hw_params *params) {
    struct stat file, null;
    assert(stat("/dev/null", &null) == 0 && fstat(fd, &file) == 0);
    assert(S_ISCHR(file.st_mode) && file.st_rdev == null.st_rdev);
    assert(fcntl(fd, F_GETFL) & O_NONBLOCK);
    if (capture == -1) {
        capture = fd;
    } else {
        assert(fd != capture && playback == -1);
        playback = fd;
    }

    const int first = SNDRV_PCM_HW_PARAM_FIRST_INTERVAL;
    struct snd_interval rate = params->intervals[SNDRV_PCM_HW_PARAM_RATE - first];
    struct snd_interval channels = params->intervals[SNDRV_PCM_HW_PARAM_CHANNELS - first];
    struct snd_interval size = params->intervals[SNDRV_PCM_HW_PARAM_BUFFER_SIZE - first];
    assert(rate.min == 48000 && rate.max == 48000);
    assert(channels.min == 2 && channels.max == 2);
    assert(size.integer && size.min == 960 && size.max == 1920);
    assert(params->rmask == UINT32_MAX);
    assert(params->masks[SNDRV_PCM_HW_PARAM_ACCESS].bits[0] ==
           (1u << SNDRV_PCM_ACCESS_RW_INTERLEAVED));

    // Simulate hardware selecting a single supported sample format.
    struct snd_mask *formats = &params->masks[SNDRV_PCM_HW_PARAM_FORMAT];
    assert(formats->bits[0] & (1u << SNDRV_PCM_FORMAT_S16_LE));
    memset(formats, 0, sizeof(*formats));
    formats->bits[0] = 1u << SNDRV_PCM_FORMAT_S16_LE;
}

int __wrap_ioctl(int fd, unsigned long request, ...) {
    if (request == SNDRV_PCM_IOCTL_HW_PARAMS) {
        va_list args;
        va_start(args, request);
        configure(fd, va_arg(args, struct snd_pcm_hw_params *));
        va_end(args);
        return 0;
    }
    assert(fd == capture || fd == playback);
    switch (request) {
    case SNDRV_PCM_IOCTL_PREPARE:
        prepares++;
        return 0;
    case SNDRV_PCM_IOCTL_DRAIN:
        assert(fd == playback);
        return ++drains % 2 ? fail(EAGAIN) : 0;
    case SNDRV_PCM_IOCTL_DROP:
        drops++;
        return 0;
    default:
        assert(0 && "unexpected ALSA request");
    }
}

int __real_poll(struct pollfd *, nfds_t, int);
ssize_t __real_read(int, void *, size_t);
ssize_t __real_write(int, const void *, size_t);

int __wrap_poll(struct pollfd *p, nfds_t count, int timeout) {
    if (count != 1 || (p->fd != capture && p->fd != playback))
        return __real_poll(p, count, timeout);
    assert(p->events == (p->fd == capture ? POLLIN : POLLOUT));
    assert(timeout >= 1 && timeout <= 2000);
    if (++polls == 1)
        return fail(EINTR);
    p->revents = p->events;
    return 1;
}

ssize_t __wrap_read(int fd, void *buf, size_t n) {
    if (fd != capture)
        return __real_read(fd, buf, n);
    assert(n > 0 && n % 4 == 0);
    switch (++reads) {
    case 1:
        return fail(EINTR);
    case 2:
        return fail(EAGAIN);
    case 3:
        // This prefix must be discarded when the capture overrun follows.
        assert(n >= 128);
        memset(buf, 88, 128);
        return 128;
    case 4:
        return fail(EPIPE);
    }
    if (n > 128)
        n = 128;
    uint8_t *bytes = buf;
    for (size_t i = 0; i < n; i += 2) {
        uint16_t sample = captured_samples++;
        bytes[i] = sample;
        bytes[i + 1] = sample >> 8;
    }
    return n;
}

ssize_t __wrap_write(int fd, const void *buf, size_t n) {
    if (fd != playback)
        return __real_write(fd, buf, n);
    assert(n > 0 && n % 4 == 0);
    switch (++writes) {
    case 1:
        return fail(EINTR);
    case 2:
        return fail(EAGAIN);
    case 4:
        // The playback underrun must not cause a submitted prefix to repeat.
        return fail(EPIPE);
    }
    if (n > 256)
        n = 256;
    const uint8_t *bytes = buf;
    for (size_t i = 0; i < n; i += 2) {
        uint16_t sample = bytes[i] | (bytes[i + 1] << 8);
        assert(sample == (uint16_t)played_samples++);
    }
    return n;
}

void verify_audio(void) {
    assert(captured_samples == 96000 && played_samples == 96000);
    assert(polls == 3 && prepares == 6 && drops == 2 && drains == 4);
    assert(fcntl(capture, F_GETFD) == -1 && errno == EBADF);
    assert(fcntl(playback, F_GETFD) == -1 && errno == EBADF);
    capture = playback = -1;
}
