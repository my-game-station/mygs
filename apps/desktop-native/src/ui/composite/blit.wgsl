struct Parameters {
    uv: vec4f,
    opacity: f32,
    sample_step: vec2f,
}
@group(0) @binding(0) var surface: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var<uniform> parameters: Parameters;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let p = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0), p);
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4f {
    let uv = parameters.uv.xy + in.uv * parameters.uv.zw;
    let d = parameters.sample_step;
    let center = textureSample(surface, linear_sampler, uv);
    if all(d == vec2f(0.0)) {
        return center * parameters.opacity;
    }
    let a = d * 1.384615;
    let b = d * 3.230769;
    return parameters.opacity * (center * 0.227027
        + (textureSample(surface, linear_sampler, uv + a)
        + textureSample(surface, linear_sampler, uv - a)) * 0.316216
        + (textureSample(surface, linear_sampler, uv + b)
        + textureSample(surface, linear_sampler, uv - b)) * 0.070270);
}
