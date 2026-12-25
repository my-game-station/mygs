/* MIT License. Copyright (c) 2026 MyGS contributors.
 * A capture-only adapter over public GStreamer/GObject APIs. No PipeWire
 * implementation is copied here. Producer timestamps must be validated before
 * using this element and normalized against the pipeline clock by its owner.
 */
#include <gst/gst.h>
#include <gst/base/gstbasesrc.h>

static void capture_times(GstBaseSrc *source, GstBuffer *buffer,
                          GstClockTime *start, GstClockTime *end) {
    (void)source;
    (void)buffer;
    /* This is real live capture, not a pseudo-live zero-based file source.
     * GstBaseSrc must not shift a producer's absolute monotonic PTS to the
     * delivery time of the first buffer. We do not request clock waiting here.
     */
    *start = GST_CLOCK_TIME_NONE;
    *end = GST_CLOCK_TIME_NONE;
}
static void capture_class_init(gpointer klass, gpointer data) {
    (void)data;
    GST_BASE_SRC_CLASS(klass)->get_times = capture_times;
    gst_element_class_set_static_metadata(GST_ELEMENT_CLASS(klass),
        "MyGS producer-clock PipeWire source", "Source/Video",
        "Preserves verified producer timestamps without pseudo-live rebasing",
        "MyGS contributors");
}
int mygs_register_clocked_pipewire_source(void) {
    static gsize registration;
    if (g_once_init_enter(&registration)) {
        gboolean ok = FALSE;
        GstElement *parent = gst_element_factory_make("pipewiresrc", NULL);
        if (parent) {
            GType parent_type = G_OBJECT_TYPE(parent);
            GTypeQuery query;
            g_type_query(parent_type, &query);
            if (g_type_is_a(parent_type, GST_TYPE_BASE_SRC) &&
                query.class_size >= sizeof(GstBaseSrcClass) && query.instance_size) {
                GType type = g_type_register_static_simple(parent_type,
                    "MygsProducerClockPipeWireSrc", query.class_size,
                    capture_class_init, query.instance_size, NULL, 0);
                if (type) ok = gst_element_register(NULL, "mygsclockpipewiresrc", GST_RANK_NONE, type);
            }
            gst_object_unref(parent);
        }
        g_once_init_leave(&registration, ok ? 1 : 2);
    }
    return registration == 1;
}
