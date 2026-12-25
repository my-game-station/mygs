struct Params {
    values: array<vec4f, 10>,
    // Width, height, and original opacity for the source and each tag.
    images: array<vec4f, 128>,
};
@group(0) @binding(0) var pixels: texture_2d_array<f32>;
@group(0) @binding(1) var<uniform> params: Params;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) coord: vec2f,
};

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let p = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0), p);
}

fn quantize(value: vec4f) -> vec4f {
    return floor(value * 255.0 + 0.5) / 255.0;
}

fn premul(color: vec4f) -> vec4f {
    return vec4f(color.rgb * color.a, color.a);
}

fn texel(layer: i32, uv: vec2f) -> vec4f {
    if any(uv < vec2f(0.0)) || any(uv >= vec2f(1.0)) {
        return vec4f(0.0);
    }
    let size = params.images[layer].xy;
    let at = max(uv * size - 0.5, vec2f(0.0));
    let low = vec2i(at);
    let high = min(low + vec2i(1), vec2i(size) - vec2i(1));
    let f = fract(at);
    let a = premul(textureLoad(pixels, low, layer, 0));
    let b = premul(textureLoad(pixels, vec2i(high.x, low.y), layer, 0));
    let c = premul(textureLoad(pixels, vec2i(low.x, high.y), layer, 0));
    let d = premul(textureLoad(pixels, high, layer, 0));
    let blended = a * ((1.0 - f.x) * (1.0 - f.y)) + b * (f.x * (1.0 - f.y))
        + c * ((1.0 - f.x) * f.y) + d * (f.x * f.y);
    if blended.a <= 0.0 {
        return vec4f(0.0);
    }
    return quantize(vec4f(blended.rgb / blended.a, blended.a));
}

fn over(dst: vec4f, src: vec4f, opacity: f32) -> vec4f {
    let paint = premul(src) * opacity;
    return paint + dst * (1.0 - paint.a);
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4f {
    let area = params.values[0];
    let frame = params.values[1];
    let rotation = params.values[2];
    let source = params.values[3];
    let effect = params.values[4];
    let border = params.values[5];
    let offset = area.xy + in.coord * area.zw - frame.xy;
    let point = vec2f(offset.x * rotation.y + offset.y * rotation.x,
                      offset.y * rotation.y - offset.x * rotation.x);
    let half_size = frame.zw * 0.5;
    let edge = abs(point) - half_size + rotation.z;
    let distance = length(max(edge, vec2f(0.0))) + min(max(edge.x, edge.y), 0.0) - rotation.z;
    let mask = clamp(0.5 - distance, 0.0, 1.0);
    var color = vec4f(0.0);
    if mask < 1.0 && rotation.w > 0.0 {
        let d = half_size - abs(point - vec2f(0.0, 18.0 * rotation.w));
        let coverage = vec2f(0.5) + 0.5 * tanh(d * 0.052 / rotation.w);
        color.a = rotation.w * coverage.x * coverage.y * (1.0 - mask) / 3.0;
    }
    if mask > 0.0 {
        let vector = vec2f(sin(radians(145.0)), -cos(radians(145.0)));
        let g = clamp(0.5 + dot(point, vector) / dot(frame.zw, abs(vector)), 0.0, 1.0);
        color = over(color, quantize(mix(params.values[6], params.values[7], g)), (1.0 - effect.z) * mask);
        color = over(color, quantize(mix(params.values[8], params.values[9], g)), effect.z * mask);

        var ink = texel(0, (point + half_size - source.xy) / source.zw);
        if effect.y > 0.0 {
            let grey = dot(ink.rgb, vec3f(0.213, 0.715, 0.072)) * 0.7;
            ink = quantize(vec4f(mix(ink.rgb, vec3f(grey), effect.y), ink.a));
        }
        color = over(color, ink, mask);
        let uv = (point + half_size) / frame.zw;
        for (var i = 1; i < i32(effect.w); i++) {
            color = over(color, texel(i, uv), params.images[i].z * mask);
        }
        color = over(color, border, clamp(distance + effect.x + 0.5, 0.0, 1.0) * mask * effect.x);
    }
    if color.a > 0.0 {
        return premul(quantize(vec4f(color.rgb / color.a, color.a)));
    }
    return color;
}
