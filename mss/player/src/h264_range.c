/* MIT. Bounded metadata query using GStreamer's existing H264 parser.
 * All codecparser structures and ownership stay in C. No pixel/data mutation. */
#define GST_USE_UNSTABLE_API
#include <gst/codecparsers/gsth264parser.h>
#include <stdint.h>
#include <stddef.h>

#define MAX_AU (4u * 1024u * 1024u)
#define MAX_PARAMETER_NAL 4096u
#define MAX_NALS 1024u

typedef struct { GstH264NalParser *parser; } MygsH264Range;

void *mygs_h264_range_new(void) {
    guint major, minor, micro, nano;
    gst_version(&major, &minor, &micro, &nano);
    /* Necessary core-version guard only; deployment must independently match
     * codecparsers headers/library (the codecparser structs are unstable). */
    if (major != GST_VERSION_MAJOR || minor != GST_VERSION_MINOR) return NULL;
    MygsH264Range *state = g_new0(MygsH264Range, 1);
    state->parser = gst_h264_nal_parser_new();
    if (!state->parser) { g_free(state); return NULL; }
    return state;
}
void mygs_h264_range_free(void *opaque) {
    MygsH264Range *state = opaque;
    if (!state) return;
    gst_h264_nal_parser_free(state->parser);
    g_free(state);
}
static void mygs_h264_range_reset(MygsH264Range *state) {
    gst_h264_nal_parser_free(state->parser);
    state->parser = gst_h264_nal_parser_new();
}
/* Resource admission only: read the PPS prefix through slice-group count.
 * No allocation and no replacement for the official full PPS parser below. */
typedef struct {
    const uint8_t *data;
    size_t size, position;
    unsigned zeros, remaining;
    uint8_t current;
} PpsPrefix;
static gboolean pps_bit(PpsPrefix *bits, unsigned *value) {
    if (!bits->remaining) {
        if (bits->position >= bits->size) return FALSE;
        uint8_t byte = bits->data[bits->position++];
        if (bits->zeros >= 2) {
            if (byte == 3) {
                if (bits->position >= bits->size || bits->data[bits->position] > 3) return FALSE;
                byte = bits->data[bits->position++];
                bits->zeros = 0;
            } else if (byte <= 2) {
                return FALSE; /* Missing required emulation prevention. */
            }
        }
        bits->zeros = byte == 0 ? bits->zeros + 1 : 0;
        bits->current = byte;
        bits->remaining = 8;
    }
    *value = (bits->current >> --bits->remaining) & 1;
    return TRUE;
}
static gboolean pps_ue(PpsPrefix *bits, uint32_t *value) {
    unsigned bit, zeros = 0;
    do {
        if (!pps_bit(bits, &bit)) return FALSE;
        if (!bit && ++zeros > 31) return FALSE;
    } while (!bit);
    uint32_t suffix = 0;
    for (unsigned i = 0; i < zeros; ++i) {
        if (!pps_bit(bits, &bit)) return FALSE;
        suffix = (suffix << 1) | bit;
    }
    *value = ((UINT32_C(1) << zeros) - 1) + suffix;
    return TRUE;
}
int mygs_h264_pps_admitted(const uint8_t *nal, size_t size) {
    if (!nal || size < 2 || size > MAX_PARAMETER_NAL || (nal[0] & 0x80) ||
        (nal[0] & 31) != GST_H264_NAL_PPS) return 0;
    PpsPrefix bits = {.data = nal + 1, .size = size - 1};
    uint32_t pps, sps, groups;
    unsigned entropy, order;
    return pps_ue(&bits, &pps) && pps <= 255 &&
        pps_ue(&bits, &sps) && sps <= 31 &&
        pps_bit(&bits, &entropy) && pps_bit(&bits, &order) &&
        pps_ue(&bits, &groups) && groups == 0;
}
/* 0=unavailable, 1=explicit full, 2=explicit limited, 3=valid H264 default limited.
 * H264 Annex E.2.1 infers video_full_range_flag=0 when its syntax is absent.
 * That inference is used only after a valid slice resolves its valid PPS/SPS. */
int mygs_h264_range_read(void *opaque, const uint8_t *data, size_t size) {
    MygsH264Range *state = opaque;
    if (!state || !state->parser) return 0;
    if (!data || !size || size > MAX_AU) { mygs_h264_range_reset(state); return 0; }
    guint offset = 0, count = 0;
    int result = 0, active_sps = -1;
    while (offset < size) {
        GstH264NalUnit nal = {0};
        GstH264ParserResult found = gst_h264_parser_identify_nalu(state->parser, data, offset, size, &nal);
        if ((found != GST_H264_PARSER_OK && found != GST_H264_PARSER_NO_NAL_END) ||
            !nal.valid || !nal.size || nal.offset < offset || nal.offset > size ||
            nal.size > size - nal.offset || ++count > MAX_NALS) goto invalid;
        if (nal.type == GST_H264_NAL_SPS) {
            GstH264SPS sps = {0};
            gboolean valid = nal.size <= MAX_PARAMETER_NAL &&
                gst_h264_parse_sps(&nal, &sps) == GST_H264_PARSER_OK && sps.valid &&
                sps.width > 0 && sps.width <= 8192 && sps.height > 0 && sps.height <= 8192 &&
                gst_h264_parser_update_sps(state->parser, &sps) == GST_H264_PARSER_OK;
            gst_h264_sps_clear(&sps);
            if (!valid) goto invalid;
        } else if (nal.type == GST_H264_NAL_PPS) {
            GstH264PPS pps = {0};
            /* The general parser allocates a declared FMO map before rejecting
             * truncation. Admission MUST happen before that function call. */
            gboolean valid = nal.size <= MAX_PARAMETER_NAL &&
                mygs_h264_pps_admitted(nal.data + nal.offset, nal.size) &&
                gst_h264_parse_pps(state->parser, &nal, &pps) == GST_H264_PARSER_OK &&
                pps.valid && pps.num_slice_groups_minus1 == 0 &&
                gst_h264_parser_update_pps(state->parser, &pps) == GST_H264_PARSER_OK;
            gst_h264_pps_clear(&pps);
            if (!valid) goto invalid;
        } else if (nal.type == GST_H264_NAL_SLICE || nal.type == GST_H264_NAL_SLICE_IDR) {
            GstH264SliceHdr slice = {0};
            if (gst_h264_parser_parse_slice_hdr(state->parser, &nal, &slice, FALSE, FALSE) != GST_H264_PARSER_OK ||
                !slice.pps || !slice.pps->valid || !slice.pps->sequence || !slice.pps->sequence->valid) goto invalid;
            const GstH264SPS *sps = slice.pps->sequence;
            if (active_sps >= 0 && active_sps != sps->id) goto invalid;
            active_sps = sps->id;
            int range = !sps->vui_parameters_present_flag || !sps->vui_parameters.video_signal_type_present_flag
                ? 3 : (sps->vui_parameters.video_full_range_flag ? 1 : 2);
            if (result && (result == 1) != (range == 1)) goto invalid;
            result = range;
        } else if (nal.type == GST_H264_NAL_SLICE_DPA || nal.type == GST_H264_NAL_SLICE_DPB ||
                   nal.type == GST_H264_NAL_SLICE_DPC || nal.type == GST_H264_NAL_SUBSET_SPS) {
            goto invalid; /* Not the negotiated native single-view profile. */
        } else if (gst_h264_parser_parse_nal(state->parser, &nal) != GST_H264_PARSER_OK) {
            goto invalid;
        }
        offset = nal.offset + nal.size;
        if (found == GST_H264_PARSER_NO_NAL_END) break; /* Input is one complete AU. */
    }
    return result;
invalid:
    mygs_h264_range_reset(state);
    return 0;
}
