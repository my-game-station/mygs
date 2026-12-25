#version 450
// P010 limited-range BT.2020 Y'CbCr to full-range R'G'B'. In PQ mode the
// values stay PQ coded. In SDR mode (an SDR game in an HDR stream) they are
// decoded to nits, reference white becomes 1.0, BT.2020 becomes BT.709,
// and the result is clamped and sRGB coded for an SDR swapchain.
// Every number except the PQ and sRGB curves comes from src/hdr.rs, and
// pq_to_sdr() there is the CPU reference of the SDR branch.
// Regenerate: glslangValidator -V shaders/hdr.frag -o shaders/hdr.frag.spv
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 color;
layout(set = 2, binding = 0) uniform sampler2D luma;
layout(set = 2, binding = 1) uniform sampler2D chroma;
layout(set = 3, binding = 0) uniform Convert {
    vec4 rows[3];      // R', G', B' from (Y, Cb, Cr, 1) UNORM samples
    vec4 source;       // picture rectangle: origin xy, size zw, normalised
    vec4 chroma_shift; // xy added to the chroma coordinate (left siting)
    vec4 to709[3];     // linear BT.2020 to BT.709 rows, w unused
    vec4 sdr;          // x: 1 for SDR output; y: 10000 / reference white nits
};

void main() {
    vec2 uv = source.xy + v_uv * source.zw;
    vec4 s = vec4(texture(luma, uv).r, texture(chroma, uv + chroma_shift.xy).rg, 1.0);
    vec3 rgb = vec3(dot(rows[0], s), dot(rows[1], s), dot(rows[2], s));
    if (sdr.x > 0.5) {
        vec3 p = pow(clamp(rgb, 0.0, 1.0), vec3(1.0 / 78.84375));
        vec3 l = pow(max(p - 0.8359375, 0.0) / (18.8515625 - 18.6875 * p), vec3(1.0 / 0.1593017578125));
        l *= sdr.y;
        l = clamp(vec3(dot(to709[0].xyz, l), dot(to709[1].xyz, l), dot(to709[2].xyz, l)), 0.0, 1.0);
        rgb = mix(12.92 * l, 1.055 * pow(l, vec3(1.0 / 2.4)) - 0.055, greaterThan(l, vec3(0.0031308)));
    }
    color = vec4(rgb, 1.0);
}
