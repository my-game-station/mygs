struct Frame {
    scene: vec4<f32>, // animation time, aspect ratio, detail, object count
    words: vec4<u32>,  // frame number, timestamp hi/lo, cell size in pixels
    marker: vec4<u32>, // Gray-coded frame strip, flash, latency block size (0 hides it), width
}
@group(0) @binding(0) var<uniform> frame: Frame;

fn hash(value: u32) -> f32 {
    var x = value;
    x = (x ^ (x >> 16u)) * 0x7feb352du;
    x = (x ^ (x >> 15u)) * 0x846ca68bu;
    x = x ^ (x >> 16u);
    return f32(x & 0x00ffffffu) / 16777216.0;
}

fn turn(p: vec2<f32>, radians: f32) -> vec2<f32> {
    let c = cos(radians);
    let s = sin(radians);
    return vec2(c * p.x - s * p.y, s * p.x + c * p.y);
}

struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) light: f32,
    @location(2) @interpolate(flat) id: u32,
}

@vertex
fn scene_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) id: u32) -> Vertex {
    var corners = array<vec2<f32>, 6>(
        vec2(-1., -1.), vec2(1., -1.), vec2(1., 1.),
        vec2(-1., -1.), vec2(1., 1.), vec2(-1., 1.)
    );
    let uv = corners[vertex % 6u];
    let face = vertex / 6u;
    let direction = select(-1., 1., face % 2u == 0u);
    var point = vec3(direction, uv);
    var normal = vec3(direction, 0., 0.);
    if face >= 4u {
        point = point.yzx;
        normal = normal.yzx;
    } else if face >= 2u {
        point = point.zxy;
        normal = normal.zxy;
    }
    let seed = id * 7u + 1u;
    let time = frame.scene.x;
    let angle = hash(seed) * 6.28 + time * (0.45 + hash(seed + 1u));
    point = vec3(turn(point.xz, angle).x, point.y, turn(point.xz, angle).y);
    normal = vec3(turn(normal.xz, angle).x, normal.y, turn(normal.xz, angle).y);
    let tilt = angle * 0.71;
    point = vec3(point.x, turn(point.yz, tilt));
    normal = vec3(normal.x, turn(normal.yz, tilt));
    let side = ceil(pow(frame.scene.w, 1. / 3.));
    let index = f32(id);
    let row = floor(index / side);
    let cell = vec3(index - row * side, row - floor(row / side) * side, floor(row / side));
    let spread = 32. / side;
    point = point * spread * (0.24 + hash(seed + 2u) * 0.12)
        + (cell + vec3(0.5) - side / 2.) * spread
        + vec3(hash(seed + 3u) - 0.5, sin(time * 0.7 + angle) * 0.28, hash(seed + 4u) - 0.5);
    let camera = turn(point.xz, time * 0.38);
    let camera_yz = turn(vec2(point.y, camera.y), 0.24 + 0.12 * sin(time * 0.41));
    let depth = camera_yz.y + 36.;
    var out: Vertex;
    out.position = vec4(1.35 * (camera.x + 4. * sin(time * 0.55)) / frame.scene.y,
        1.35 * (camera_yz.x + 3. * cos(time * 0.43)), depth - 0.5, depth);
    out.uv = uv * 0.5 + 0.5;
    out.light = 0.38 + 0.62 * max(0., dot(normal, normalize(vec3(0.5, 0.8, 0.6))));
    out.id = id;
    return out;
}

@fragment
fn scene_fragment(in: Vertex) -> @location(0) vec4<f32> {
    let coordinate = in.uv * frame.scene.z;
    let grid = vec2<u32>(coordinate);
    let fine = vec2<u32>(coordinate * 8.);
    let checker = f32((grid.x ^ grid.y) & 1u);
    let noise = hash(fine.x * 1337u ^ fine.y * 32749u ^ (in.id + 1u) * 0x9e3779b9u);
    let line = step(0.91, max(fract(coordinate.x), fract(coordinate.y)));
    let seed = in.id * 11u;
    let color = vec3(hash(seed + 1u), hash(seed + 2u), hash(seed + 3u)) * 0.70 + 0.16;
    return vec4(color * in.light * (0.33 + checker * 0.27 + noise * 0.34) + line * 0.24, 1.);
}

@vertex
fn overlay_vertex(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32((vertex << 1u) & 2u) * 2. - 1., f32(vertex & 2u) * 2. - 1., 0., 1.);
}

@fragment
fn background_fragment(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let time = frame.scene.x;
    let cell = f32(frame.words.w);
    let p = turn(pixel.xy / cell, 0.12 * sin(time * 0.31))
        + vec2(5. * time, 4. * sin(time * 0.58)) + vec2(1024.);
    let tile = vec2<u32>(p * (0.6 + frame.scene.z * 0.06));
    let noise = hash(tile.x * 4591u ^ tile.y * 11593u);
    let grid = step(0.86, max(fract(p.x / 5.), fract(p.y / 5.)));
    return vec4(vec3(0.012, 0.022, 0.041) + noise * 0.027 + grid * 0.023, 1.);
}

fn glyph(digit: u32) -> u32 {
    var font = array<u32, 16>(
        31599u, 11415u, 29671u, 29647u, 23497u, 31183u, 31215u, 29257u,
        31727u, 31695u, 11245u, 27566u, 31015u, 27502u, 31143u, 31140u
    );
    return font[digit];
}

// Top-right latency marker, 18 by 11 blocks on black: an 8-block square at the right that is
// white for the first frame after an input, and on row 9 a strip of a white guard, 16 bits of
// the Gray-coded frame counter most significant first, and a white guard.
// Returns 1 for white, 0 for black, -1 outside the marker.
fn latency_marker(p: vec2<u32>) -> i32 {
    let block = frame.marker.z;
    let left = frame.marker.w - min(frame.marker.w, 18u * block);
    if block == 0u || p.x < left || p.y >= 11u * block {
        return -1;
    }
    let xy = vec2((p.x - left) / block, p.y / block);
    if xy.y < 8u && xy.x >= 10u {
        return i32(frame.marker.y);
    }
    if xy.y == 9u && xy.x < 18u {
        if xy.x == 0u || xy.x == 17u {
            return 1;
        }
        return i32((frame.marker.x >> (16u - xy.x)) & 1u);
    }
    return 0;
}

@fragment
fn overlay_fragment(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<u32>(pixel.xy);
    let latency = latency_marker(p);
    if latency >= 0 {
        return vec4(vec3(f32(latency)), 1.);
    }
    let cell = frame.words.w;
    let xy = p / cell;
    if xy.x >= 33u || xy.y >= 16u {
        discard;
    }
    var white = false;
    if xy.y < 10u {
        if xy.x >= 14u { discard; }
        if xy.x == 0u || xy.y == 0u {
            white = true;
        } else if xy.x < 13u && xy.y < 9u {
            let index = (xy.y - 1u) * 12u + xy.x - 1u;
            white = ((frame.words[index / 32u] >> (31u - index % 32u)) & 1u) != 0u;
        }
    } else {
        // Eight hex digits for frame, 16 for monotonic microseconds, on separate rows.
        let scale = max(1u, cell / 2u);
        let row = (p.y - cell * 10u) / scale;
        let column = p.x / scale;
        let digit = column / 4u;
        if row < 5u && digit < 8u && column % 4u < 3u {
            let nibble = (frame.words[0] >> (28u - 4u * digit)) & 15u;
            white = ((glyph(nibble) >> (14u - row * 3u - column % 4u)) & 1u) != 0u;
        } else if row >= 6u {
            let small = scale;
            let y = (p.y - cell * 10u - 6u * scale) / small;
            let x = p.x / small;
            let index = x / 4u;
            if y < 5u && index < 16u && x % 4u < 3u {
                let nibble = (frame.words[1u + index / 8u] >> (28u - 4u * (index % 8u))) & 15u;
                white = ((glyph(nibble) >> (14u - y * 3u - x % 4u)) & 1u) != 0u;
            }
        }
    }
    return vec4(vec3(select(0., 1., white)), 1.);
}
