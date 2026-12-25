#version 450
// Cursor art is sRGB and the SDR swapchain takes sRGB: drawn unchanged.
// Regenerate: glslangValidator -V shaders/cursor_sdr.frag -o shaders/cursor_sdr.frag.spv
layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 color;
layout(set = 2, binding = 0) uniform sampler2D cursor_image;

void main() {
    color = texture(cursor_image, v_uv);
}
