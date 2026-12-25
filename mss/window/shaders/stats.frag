#version 450
// The monochrome SDL bitmap is displayed at SDR reference white on the PQ surface.
// Regenerate: glslangValidator -V shaders/stats.frag -o shaders/stats.frag.spv
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 color;
layout(set = 2, binding = 0) uniform sampler2D text_image;
void main() {
    float gray = mix(0.12, 0.58, texture(text_image, v_uv).r);
    color = vec4(vec3(gray), 1.0);
}
