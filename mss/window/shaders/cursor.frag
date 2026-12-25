#version 450
// Cursor art is sRGB. Convert to BT.2020 at 203 nits SDR white on the HDR10 surface.
// Regenerate: glslangValidator -V shaders/cursor.frag -o shaders/cursor.frag.spv
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 color;
layout(set = 2, binding = 0) uniform sampler2D cursor_image;

void main() {
    vec4 rgba = texture(cursor_image, v_uv);
    vec3 linear = mix(rgba.rgb / 12.92, pow((rgba.rgb + 0.055) / 1.055, vec3(2.4)),
                      greaterThan(rgba.rgb, vec3(0.04045)));
    mat3 to2020 = mat3(0.6274, 0.0691, 0.0164,
                       0.3293, 0.9195, 0.0880,
                       0.0433, 0.0114, 0.8956);
    vec3 pq = pow(to2020 * linear * 0.0203, vec3(0.1593017578));
    pq = pow((0.8359375 + 18.8515625 * pq) / (1.0 + 18.6875 * pq), vec3(78.84375));
    color = vec4(pq, rgba.a);
}
