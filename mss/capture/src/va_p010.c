// SPDX-License-Identifier: MIT
// Import a linear dma-buf frame as one VA surface: the two contiguous P010 planes
// (HDR) or single-plane BGRx (Gamescope GPU on Intel and AMD). Keep a reference to
// the original PipeWire buffer until the encoder releases it.
#include <gst/gst.h>
#ifdef MYGS_HAVE_GST_VA
#define GST_USE_UNSTABLE_API
#include <dlfcn.h>
#include <fcntl.h>
#include <gst/allocators/gstdmabuf.h>
#include <gst/va/gstvaallocator.h>
#include <gst/va/gstvadisplay_drm.h>
#include <gst/va/gstvautils.h>
#include <unistd.h>

// Devices running a shared build may only have the NVIDIA or software stack.
// Load the VA library on first use, independently of the other capture paths.
static struct {
    __typeof__(&gst_va_display_drm_new_from_path) open;
    __typeof__(&gst_va_display_initialize) initialize;
    __typeof__(&gst_context_set_va_display) set_display;
    __typeof__(&gst_va_dmabuf_allocator_new) allocator;
    __typeof__(&gst_va_allocator_peek_display) display;
    __typeof__(&gst_va_dmabuf_memories_setup) import;
} va;

static gboolean load_va(void) {
    static gsize status;
    if (g_once_init_enter(&status)) {
        void *lib = dlopen("libgstva-1.0.so.0", RTLD_NOW | RTLD_LOCAL);
        if (lib) {
            va.open = dlsym(lib, "gst_va_display_drm_new_from_path");
            va.initialize = dlsym(lib, "gst_va_display_initialize");
            va.set_display = dlsym(lib, "gst_context_set_va_display");
            va.allocator = dlsym(lib, "gst_va_dmabuf_allocator_new");
            va.display = dlsym(lib, "gst_va_allocator_peek_display");
            va.import = dlsym(lib, "gst_va_dmabuf_memories_setup");
        }
        gboolean ready = va.open && va.initialize && va.set_display && va.allocator && va.display && va.import;
        if (lib && !ready) dlclose(lib);
        g_once_init_leave(&status, ready ? 1 : 2);
    }
    return status == 1;
}

GstAllocator *mygs_va_importer(GstElement *encoder, const char *device) {
    if (!load_va()) return NULL;
    g_autoptr(GstVaDisplay) display = va.open(device);
    if (!display || !va.initialize(display))
        return NULL;
    g_autoptr(GstContext) context = gst_context_new(GST_VA_DISPLAY_HANDLE_CONTEXT_TYPE_STR, TRUE);
    va.set_display(context, display);
    gst_element_set_context(encoder, context);
    return va.allocator(display);
}

GstBuffer *mygs_va_surface(GstAllocator *allocator, GstBuffer *input, GstVideoFormat format, guint width,
                          guint height, gint pitch, gsize first, gsize uv) {
    GstMemory *memory = gst_buffer_peek_memory(input, 0);
    if (!gst_is_dmabuf_memory(memory))
        return NULL;
    int fd = fcntl(gst_dmabuf_memory_get_fd(memory), F_DUPFD_CLOEXEC, 0);
    if (fd < 0)
        return NULL;
    g_autoptr(GstMemory) imported = gst_dmabuf_allocator_alloc(allocator, fd, memory->maxsize);
    if (!imported) {
        close(fd);
        return NULL;
    }
    GstVideoInfo video;
    gst_video_info_set_format(&video, format, width, height);
    video.stride[0] = video.stride[1] = pitch;
    video.offset[0] = memory->offset + first;
    video.offset[1] = memory->offset + uv;
    GstVideoInfoDmaDrm drm;
    gst_video_info_dma_drm_init(&drm);
    if (!gst_video_info_dma_drm_from_video_info(&drm, &video, 0))
        return NULL;
    // Use the actual plane layout for a linear DRM object.
    drm.vinfo = video;
    GstVaDisplay *display = va.display(allocator);
    GstMemory *planes[GST_VIDEO_MAX_PLANES] = {imported, imported};
    uintptr_t fds[GST_VIDEO_MAX_PLANES] = {(uintptr_t)fd, (uintptr_t)fd};
    if (!va.import(display, &drm, planes, fds, video.offset, VA_SURFACE_ATTRIB_USAGE_HINT_ENCODER))
        return NULL;
    GstBuffer *out = gst_buffer_new();
    gst_buffer_append_memory(out, g_steal_pointer(&imported));
    gst_buffer_add_video_meta_full(out, GST_VIDEO_FRAME_FLAG_NONE, format, width, height,
                                   GST_VIDEO_INFO_N_PLANES(&video), video.offset, video.stride);
    gst_buffer_add_parent_buffer_meta(out, input);
    return out;
}
// Whether this device's VA driver takes a linear BGRx dma-buf like the compositor's.
// The test buffer comes from GBM, loaded on first use like the VA library.
gboolean mygs_va_import_probe(const char *device) {
    if (!load_va()) return FALSE;
    void *lib = dlopen("libgbm.so.1", RTLD_NOW | RTLD_LOCAL);
    if (!lib) return FALSE;
    void *(*device_new)(int) = dlsym(lib, "gbm_create_device");
    void (*device_free)(void *) = dlsym(lib, "gbm_device_destroy");
    void *(*bo_new)(void *, guint32, guint32, guint32, guint32) = dlsym(lib, "gbm_bo_create");
    int (*bo_fd)(void *) = dlsym(lib, "gbm_bo_get_fd");
    guint32 (*bo_stride)(void *) = dlsym(lib, "gbm_bo_get_stride");
    void (*bo_free)(void *) = dlsym(lib, "gbm_bo_destroy");
    gboolean ok = FALSE;
    int drm = device_new && device_free && bo_new && bo_fd && bo_stride && bo_free ? open(device, O_RDWR | O_CLOEXEC) : -1;
    void *gbm = drm >= 0 ? device_new(drm) : NULL;
    // XRGB8888 ("XR24"), GBM_BO_USE_RENDERING | GBM_BO_USE_LINEAR.
    void *bo = gbm ? bo_new(gbm, 256, 256, 0x34325258, (1 << 2) | (1 << 4)) : NULL;
    int fd = bo ? bo_fd(bo) : -1;
    off_t size = fd >= 0 ? lseek(fd, 0, SEEK_END) : 0;
    g_autoptr(GstVaDisplay) display = size > 0 ? va.open(device) : NULL;
    if (display && va.initialize(display)) {
        g_autoptr(GstAllocator) importer = va.allocator(display);
        g_autoptr(GstAllocator) dmabuf = gst_dmabuf_allocator_new();
        g_autoptr(GstBuffer) input = gst_buffer_new();
        gst_buffer_append_memory(input, gst_dmabuf_allocator_alloc(dmabuf, fd, size));
        fd = -1; // owned by the memory
        g_autoptr(GstBuffer) surface =
            mygs_va_surface(importer, input, GST_VIDEO_FORMAT_BGRx, 256, 256, bo_stride(bo), 0, 0);
        ok = surface != NULL;
    }
    if (fd >= 0) close(fd);
    if (bo) bo_free(bo);
    if (gbm) device_free(gbm);
    if (drm >= 0) close(drm);
    dlclose(lib);
    return ok;
}
#else
GstAllocator *mygs_va_importer(GstElement *encoder G_GNUC_UNUSED, const char *device G_GNUC_UNUSED) {
    return NULL;
}

GstBuffer *mygs_va_surface(GstAllocator *allocator G_GNUC_UNUSED, GstBuffer *input G_GNUC_UNUSED, int format G_GNUC_UNUSED,
                          guint width G_GNUC_UNUSED, guint height G_GNUC_UNUSED, gint pitch G_GNUC_UNUSED,
                          gsize first G_GNUC_UNUSED, gsize uv G_GNUC_UNUSED) {
    return NULL;
}

gboolean mygs_va_import_probe(const char *device G_GNUC_UNUSED) {
    return FALSE;
}
#endif
