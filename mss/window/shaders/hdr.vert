#version 450
// One triangle covering the viewport. SDL GPU clip space has Y up; uv (0,0)
// is the top-left of the picture.
// Regenerate: glslangValidator -V shaders/hdr.vert -o shaders/hdr.vert.spv
layout(location = 0) out vec2 v_uv;

void main() {
    v_uv = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
    gl_Position = vec4(v_uv.x * 2.0 - 1.0, 1.0 - v_uv.y * 2.0, 0.0, 1.0);
}
