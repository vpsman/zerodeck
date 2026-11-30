// Linux V4L2 single-plane capture. The caller owns the fd. Return each mmap
// buffer to the driver after the callback has copied/decoded the frame.
#include <linux/videodev2.h>
#include <linux/v4l2-subdev.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <errno.h>
#include <string.h>

typedef int (*frame_fn)(void *, const unsigned char *, unsigned, unsigned, unsigned,
                        unsigned, unsigned, unsigned);

struct format {
    unsigned fourcc;
    unsigned step;   // distance between luma samples, zero for JPEG
    unsigned offset; // first luma byte
};

static const struct format formats[] = {
    {V4L2_PIX_FMT_YUYV, 2, 0}, {V4L2_PIX_FMT_MJPEG, 0, 0},
    {V4L2_PIX_FMT_UYVY, 2, 1}, {V4L2_PIX_FMT_GREY, 1, 0},
    {V4L2_PIX_FMT_NV12, 1, 0}, {V4L2_PIX_FMT_YUV420, 1, 0},
    {V4L2_PIX_FMT_JPEG, 0, 0},
};

// The CSI links are immutable and enabled by the kernel. Configure stream 0
// on the sensor source. The receiver exposes its format on the video node.
// Module mounting: bit 0 reflects horizontally, bit 1 vertically.
#define IMX219_FLIPS 0
int vpn_raw10(int sensor, unsigned *red_site) {
    struct v4l2_control horizontal = {.id = V4L2_CID_HFLIP, .value = IMX219_FLIPS & 1};
    struct v4l2_control vertical = {.id = V4L2_CID_VFLIP, .value = (IMX219_FLIPS >> 1) & 1};
    if (ioctl(sensor, VIDIOC_S_CTRL, &horizontal) || ioctl(sensor, VIDIOC_S_CTRL, &vertical))
        return -1;
    struct v4l2_subdev_format f = {.which = V4L2_SUBDEV_FORMAT_ACTIVE};
    f.format.width = 1640;
    f.format.height = 1232;
    f.format.code = MEDIA_BUS_FMT_SRGGB10_1X10;
    if (ioctl(sensor, VIDIOC_SUBDEV_S_FMT, &f) ||
        f.format.width != 1640 || f.format.height != 1232) return -1;
    switch (f.format.code) {
    case MEDIA_BUS_FMT_SRGGB10_1X10: *red_site = 0; return V4L2_PIX_FMT_SRGGB10P;
    case MEDIA_BUS_FMT_SBGGR10_1X10: *red_site = 3; return V4L2_PIX_FMT_SBGGR10P;
    case MEDIA_BUS_FMT_SGRBG10_1X10: *red_site = 1; return V4L2_PIX_FMT_SGRBG10P;
    case MEDIA_BUS_FMT_SGBRG10_1X10: *red_site = 2; return V4L2_PIX_FMT_SGBRG10P;
    default: return -1;
    }
}

int vpn_sensor_ctrl(int fd, int gain, int *min, int *max, int *value) {
    unsigned id = gain ? V4L2_CID_ANALOGUE_GAIN : V4L2_CID_EXPOSURE;
    struct v4l2_queryctrl q = {.id = id};
    struct v4l2_control c = {.id = id};
    if (ioctl(fd, VIDIOC_QUERYCTRL, &q) || ioctl(fd, VIDIOC_G_CTRL, &c)) return -1;
    *min = q.minimum;
    *max = q.maximum;
    *value = c.value;
    return 0;
}

int vpn_set_ctrl(int fd, int gain, int value) {
    struct v4l2_control c = {.id = gain ? V4L2_CID_ANALOGUE_GAIN : V4L2_CID_EXPOSURE,
                             .value = value};
    return ioctl(fd, VIDIOC_S_CTRL, &c);
}

int vpn_usb(int fd) {
    struct v4l2_capability cap = {0};
    return !ioctl(fd, VIDIOC_QUERYCAP, &cap) && !strcmp((char*)cap.driver, "uvcvideo") &&
           (cap.device_caps & V4L2_CAP_VIDEO_CAPTURE);
}

int vpn_capture(int fd, unsigned raw, void *ctx, frame_fn frame) {
    struct v4l2_format fmt = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    const struct format *selected = NULL;
    const struct format bayer = {raw, 1, 0};
    const struct format *choices = raw ? &bayer : formats;
    unsigned count = raw ? 1 : sizeof(formats) / sizeof(formats[0]);
    for (unsigned i = 0; i < count && !selected; ++i) {
        fmt.fmt.pix.width = raw ? 1640 : 640;
        fmt.fmt.pix.height = raw ? 1232 : 480;
        fmt.fmt.pix.pixelformat = choices[i].fourcc;
        fmt.fmt.pix.field = V4L2_FIELD_ANY;
        if (ioctl(fd, VIDIOC_S_FMT, &fmt)) continue;
        for (unsigned j = 0; j < count; ++j) {
            if (fmt.fmt.pix.pixelformat == choices[j].fourcc) selected = &choices[j];
        }
    }
    if (!selected) return -2;
    struct v4l2_requestbuffers req = {.count=raw ? 3 : 4, .type=fmt.type, .memory=V4L2_MEMORY_MMAP};
    if (ioctl(fd, VIDIOC_REQBUFS, &req) || !req.count || req.count > 4) return -2;
    void *buffers[4] = {0};
    unsigned lengths[4] = {0};
    int rc = -2;
    for (unsigned i = 0; i < req.count; ++i) {
        struct v4l2_buffer b = {.index=i, .type=fmt.type, .memory=req.memory};
        if (ioctl(fd, VIDIOC_QUERYBUF, &b)) goto done;
        buffers[i] = mmap(NULL,b.length,PROT_READ|PROT_WRITE,MAP_SHARED,fd,b.m.offset);
        if (buffers[i] == MAP_FAILED) goto done;
        lengths[i] = b.length;
        if (ioctl(fd, VIDIOC_QBUF, &b)) goto done;
    }
    if (ioctl(fd, VIDIOC_STREAMON, &fmt.type)) goto done;
    struct pollfd pfd = {.fd=fd, .events=POLLIN};
    while (!frame(ctx, NULL, 0, 0, 0, 0, 0, 0)) {
        int ready = poll(&pfd, 1, 150);
        if (!ready || (ready < 0 && errno == EINTR)) continue;
        if (ready < 0 || !(pfd.revents & POLLIN)) break;
        struct v4l2_buffer b = {.type=fmt.type, .memory=req.memory};
        if (ioctl(fd, VIDIOC_DQBUF, &b)) {
            if (errno == EAGAIN) continue;
            break;
        }
        if (b.index >= req.count || b.bytesused > lengths[b.index]) break;
        unsigned stride = fmt.fmt.pix.bytesperline;
        if (frame(ctx,buffers[b.index],b.bytesused,fmt.fmt.pix.width,fmt.fmt.pix.height,stride,
                  selected->step,selected->offset)) {
            rc = 0;
            break;
        }
        if (ioctl(fd, VIDIOC_QBUF, &b)) break;
    }
    ioctl(fd, VIDIOC_STREAMOFF, &fmt.type);
done:
    for (unsigned i=0;i<req.count;++i) if (lengths[i]) munmap(buffers[i], lengths[i]);
    return rc;
}
