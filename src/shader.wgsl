// Window view of a layered relief.
//
// Units are millimetres on the screen plane, origin in the screen centre, y down.
// A relief point has a position u on the photo (as seen from the resting eye position)
// and a sink value w: 0 = on the screen surface, towards 1 = infinitely far behind it,
// negative = in front of it. Along the line of sight through screen point p the photo
// position is exactly linear in w, so tracing the relief is a straight walk:
//     u(w) = p + w * ((p - eye.xy) * rest / eye.z - p)

struct View {
    eye: vec4<f32>,      // xyz = eye position, w = resting distance
    screen: vec4<f32>,   // xy = screen size in mm, zw = canvas size in mm
    depth: vec4<f32>,    // x = sink of the farthest point, y = sink of the nearest, z = pixels per mm, w = halo strength
    size: vec4<f32>,     // xy = canvas size in texels, z = output is not sRGB, w = debug view
    place: vec4<f32>,    // xy = centre of this screen in the scene, in mm
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var front: texture_2d<f32>;
@group(0) @binding(3) var front_near: texture_2d<f32>;
@group(0) @binding(4) var back: texture_2d<f32>;
@group(0) @binding(5) var back_near: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VsOut;
    o.pos = vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    o.uv = p;
    return o;
}

// Place on the canvas, 0 to 1. Several screens can share one scene.
fn canvas(u: vec2<f32>) -> vec2<f32> {
    return (u + view.place.xy) / view.screen.zw + 0.5;
}

fn texel(u: vec2<f32>) -> vec2<i32> {
    let t = canvas(u) * view.size.xy;
    return vec2<i32>(clamp(t, vec2<f32>(0.0), view.size.xy - 1.0));
}

fn sink(near: f32) -> f32 {
    return mix(view.depth.x, view.depth.y, near);
}

fn front_sink(u: vec2<f32>) -> f32 {
    return sink(textureLoad(front_near, texel(u), 0).r);
}

fn back_sink(u: vec2<f32>) -> f32 {
    return sink(textureLoad(back_near, texel(u), 0).r);
}

// Sharp resampling: Catmull-Rom with nine bilinear taps.
fn sample_sharp(u: vec2<f32>) -> vec4<f32> {
    let pos = canvas(u) * view.size.xy;
    let c = floor(pos - 0.5) + 0.5;
    let f = pos - c;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let t0 = (c - 1.0) / view.size.xy;
    let t3 = (c + 2.0) / view.size.xy;
    let t12 = (c + w2 / w12) / view.size.xy;
    var r = textureSampleLevel(front, smp, vec2<f32>(t12.x, t12.y), 0.0) * (w12.x * w12.y);
    r += textureSampleLevel(front, smp, vec2<f32>(t0.x, t12.y), 0.0) * (w0.x * w12.y);
    r += textureSampleLevel(front, smp, vec2<f32>(t3.x, t12.y), 0.0) * (w3.x * w12.y);
    r += textureSampleLevel(front, smp, vec2<f32>(t12.x, t0.y), 0.0) * (w12.x * w0.y);
    r += textureSampleLevel(front, smp, vec2<f32>(t12.x, t3.y), 0.0) * (w12.x * w3.y);
    r += textureSampleLevel(front, smp, vec2<f32>(t0.x, t0.y), 0.0) * (w0.x * w0.y);
    r += textureSampleLevel(front, smp, vec2<f32>(t3.x, t0.y), 0.0) * (w3.x * w0.y);
    r += textureSampleLevel(front, smp, vec2<f32>(t0.x, t3.y), 0.0) * (w0.x * w3.y);
    r += textureSampleLevel(front, smp, vec2<f32>(t3.x, t3.y), 0.0) * (w3.x * w3.y);
    return max(r, vec4<f32>(0.0));
}

fn sample_back(u: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(back, smp, canvas(u), 0.0).rgb;
}

struct Hit {
    color: vec3<f32>,
    u: vec2<f32>,
    hidden: f32,
};

fn trace(p: vec2<f32>) -> Hit {
    let dir = (p - view.eye.xy) * (view.eye.w / view.eye.z) - p;
    let w_near = view.depth.y;
    let w_far = view.depth.x;
    let travel = length(dir) * (w_far - w_near) * view.depth.z;
    let steps = i32(clamp(ceil(travel / 1.25), 2.0, 160.0));
    let dw = (w_far - w_near) / f32(steps);
    let jump = (w_far - w_near) * 0.03;

    // Front layer.
    var above = w_near - dw * 0.01;
    var below = w_far;
    for (var i = 1; i <= steps; i++) {
        let w = w_near + dw * f32(i);
        if (w >= front_sink(p + w * dir)) {
            below = w;
            break;
        }
        above = w;
    }
    for (var i = 0; i < 6; i++) {
        let w = 0.5 * (above + below);
        if (w >= front_sink(p + w * dir)) {
            below = w;
        } else {
            above = w;
        }
    }
    var hit: Hit;
    hit.u = p + below * dir;
    let gap = below - front_sink(hit.u);
    if (gap < jump) {
        let c = sample_sharp(hit.u);
        let k = c.a * view.depth.w;
        hit.color = c.rgb;
        if (k > 0.003) {
            hit.color = mix(c.rgb, sample_back(hit.u), min(k, 1.0));
        }
        hit.hidden = 0.0;
        return hit;
    }

    // The line of sight went behind an object: continue on the back layer.
    let left = max(i32(ceil((w_far - above) / dw)), 1);
    var lo = above;
    var hi = w_far;
    for (var i = 1; i <= left; i++) {
        let w = min(above + dw * f32(i), w_far);
        if (w >= back_sink(p + w * dir)) {
            hi = w;
            break;
        }
        lo = w;
    }
    for (var i = 0; i < 6; i++) {
        let w = 0.5 * (lo + hi);
        if (w >= back_sink(p + w * dir)) {
            hi = w;
        } else {
            lo = w;
        }
    }
    hit.u = p + hi * dir;
    hit.color = sample_back(hit.u);
    hit.hidden = 1.0;
    return hit;
}

fn on_edge(u: vec2<f32>) -> bool {
    let t = texel(u);
    let hi = vec2<i32>(view.size.xy) - 1;
    let a = textureLoad(front_near, clamp(t + vec2<i32>(1, 0), vec2<i32>(0), hi), 0).r;
    let b = textureLoad(front_near, clamp(t - vec2<i32>(1, 0), vec2<i32>(0), hi), 0).r;
    let c = textureLoad(front_near, clamp(t + vec2<i32>(0, 1), vec2<i32>(0), hi), 0).r;
    let d = textureLoad(front_near, clamp(t - vec2<i32>(0, 1), vec2<i32>(0), hi), 0).r;
    return max(max(a, b), max(c, d)) - min(min(a, b), min(c, d)) > 0.03;
}

@fragment
fn fs(i: VsOut) -> @location(0) vec4<f32> {
    let p = (i.uv - 0.5) * view.screen.xy;
    let first = trace(p);
    var color = first.color;
    // Smooth silhouettes: extra samples only where an object edge passes.
    if (view.depth.w > 0.0 && (first.hidden > 0.5 || on_edge(first.u))) {
        let px = 1.0 / view.depth.z;
        color += trace(p + vec2<f32>(0.375, 0.125) * px).color;
        color += trace(p + vec2<f32>(-0.125, 0.375) * px).color;
        color += trace(p + vec2<f32>(-0.375, -0.125) * px).color;
        color += trace(p + vec2<f32>(0.125, -0.375) * px).color;
        color *= 0.2;
    }
    if (view.size.w > 0.5) {
        color = mix(color, vec3<f32>(1.0, 0.0, 0.6), first.hidden * 0.7);
    }
    if (view.size.z > 0.5) {
        let lo = color * 12.92;
        let hi = 1.055 * pow(max(color, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
        color = select(hi, lo, color <= vec3<f32>(0.0031308));
    }
    return vec4<f32>(color, 1.0);
}
