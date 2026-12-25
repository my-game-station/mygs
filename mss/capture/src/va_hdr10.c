// SPDX-License-Identifier: MIT
// Some VA encoders return P010 HEVC with a Main profile indicator and no VUI.
// Preserve the coded pictures and timing. Serialize the VPS/SPS with GStreamer's
// codec parser/writer only on the HEVC P010/BT.2020 PQ encoder path.
#define GST_USE_UNSTABLE_API
#include <gst/gst.h>
#include <gst/codecparsers/gsth265parser.h>
#include <string.h>

#if __has_include(<gst/codecparsers/gsth265bitwriter.h>)
#include <gst/codecparsers/gsth265bitwriter.h>
#else
// GStreamer 1.22+ exports the public HEVC writers. Some development packages
// omit the HEVC writer header while shipping the parser header and these symbols.
extern int gst_h265_bit_writer_vps(const GstH265VPS *, gboolean, guint8 *, guint *);
extern int gst_h265_bit_writer_sps(const GstH265SPS *, gboolean, guint8 *, guint *);
extern int gst_h265_bit_writer_convert_to_nal(guint, gboolean, gboolean, gboolean,
                                              const guint8 *, gsize, guint8 *, guint *);
#endif

struct HeaderState {
    GstH265Parser *parser;
    GstH265VPS vps;
};

static void free_state(gpointer data) {
    struct HeaderState *state = data;
    gst_h265_parser_free(state->parser);
    g_free(state);
}

static gboolean main10(GstH265ProfileTierLevel *ptl) {
    if (ptl->profile_idc != 1 && ptl->profile_idc != 2)
        return FALSE;
    ptl->profile_idc = 2;
    ptl->profile_compatibility_flag[1] = 0;
    ptl->profile_compatibility_flag[2] = 1;
    return TRUE;
}

static gboolean append_header(struct HeaderState *state, GstH265NalUnit *nal, GByteArray *out) {
    if (nal->size > 65536)
        return FALSE;
    guint raw_len = nal->size + 512;
    guint encoded_len = raw_len * 2;
    g_autofree guint8 *raw = g_malloc0(raw_len);
    g_autofree guint8 *encoded = g_malloc(encoded_len);
    if (nal->type == GST_H265_NAL_VPS) {
        if (gst_h265_parser_parse_vps(state->parser, nal, &state->vps) != GST_H265_PARSER_OK ||
            !main10(&state->vps.profile_tier_level) ||
            gst_h265_bit_writer_vps(&state->vps, FALSE, raw, &raw_len) != 0)
            return FALSE;
    } else {
        GstH265SPS sps = {0};
        if (gst_h265_parser_parse_sps(state->parser, nal, &sps, TRUE) != GST_H265_PARSER_OK ||
            sps.bit_depth_luma_minus8 != 2 || sps.bit_depth_chroma_minus8 != 2 ||
            sps.chroma_format_idc != 1 || !main10(&sps.profile_tier_level))
            return FALSE;
        if (!state->vps.valid || state->vps.id != sps.vps_id)
            return FALSE;
        sps.vps = &state->vps;
        sps.vui_parameters_present_flag = 1;
        sps.vui_params.video_signal_type_present_flag = 1;
        sps.vui_params.video_format = 5;
        sps.vui_params.video_full_range_flag = 0;
        sps.vui_params.colour_description_present_flag = 1;
        sps.vui_params.colour_primaries = 9;
        sps.vui_params.transfer_characteristics = 16;
        sps.vui_params.matrix_coefficients = 9;
        if (gst_h265_bit_writer_sps(&sps, FALSE, raw, &raw_len) != 0)
            return FALSE;
    }
    if (gst_h265_bit_writer_convert_to_nal(4, FALSE, FALSE, FALSE, raw, raw_len * 8u, encoded, &encoded_len) != 0)
        return FALSE;
    g_byte_array_append(out, encoded, encoded_len);
    return TRUE;
}

static GstPadProbeReturn signal_hdr(GstPad *pad, GstPadProbeInfo *info, gpointer data) {
    struct HeaderState *state = data;
    GstBuffer *input = GST_PAD_PROBE_INFO_BUFFER(info);
    if (GST_BUFFER_FLAG_IS_SET(input, GST_BUFFER_FLAG_DELTA_UNIT))
        return GST_PAD_PROBE_OK;
    GstMapInfo map = GST_MAP_INFO_INIT;
    g_autoptr(GByteArray) out = NULL;
    gboolean ok = gst_buffer_map(input, &map, GST_MAP_READ);
    if (!ok)
        goto error;
    out = g_byte_array_new();
    guint next = 0, copied = 0;
    while (next < map.size && ok) {
        GstH265NalUnit nal = {0};
        GstH265ParserResult status = gst_h265_parser_identify_nalu(state->parser, map.data, next, map.size, &nal);
        ok = status == GST_H265_PARSER_OK || status == GST_H265_PARSER_NO_NAL_END;
        if (!ok) break;
        next = nal.offset + nal.size;
        if (nal.type != GST_H265_NAL_VPS && nal.type != GST_H265_NAL_SPS)
            continue;
        g_byte_array_append(out, map.data + copied, nal.sc_offset - copied);
        ok = append_header(state, &nal, out);
        copied = next;
    }
    if (ok && copied != 0) {
        g_byte_array_append(out, map.data + copied, map.size - copied);
        g_autoptr(GBytes) bytes = g_byte_array_free_to_bytes(g_steal_pointer(&out));
        GstBuffer *updated = gst_buffer_new_wrapped_bytes(bytes);
        gst_buffer_copy_into(updated, input, GST_BUFFER_COPY_METADATA, 0, -1);
        gst_buffer_unmap(input, &map);
        gst_buffer_unref(input);
        GST_PAD_PROBE_INFO_DATA(info) = updated;
        return GST_PAD_PROBE_OK;
    }
    gst_buffer_unmap(input, &map);
    if (ok) return GST_PAD_PROBE_OK;
error: {
    g_autoptr(GstElement) encoder = gst_pad_get_parent_element(pad);
    GST_ELEMENT_ERROR(encoder, STREAM, ENCODE, ("Invalid VA HEVC Main 10 sequence header"), (NULL));
    return GST_PAD_PROBE_DROP;
}
}

gboolean mygs_va_hdr10_install(GstElement *encoder) {
    g_autoptr(GstPad) pad = gst_element_get_static_pad(encoder, "src");
    if (!pad) return FALSE;
    struct HeaderState *state = g_new0(struct HeaderState, 1);
    state->parser = gst_h265_parser_new();
    return gst_pad_add_probe(pad, GST_PAD_PROBE_TYPE_BUFFER, signal_hdr, state, free_state) != 0;
}
