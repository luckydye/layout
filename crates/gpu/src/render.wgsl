// Draws boxes and glyphs, and finds the box under a point, from the solver's own geometry buffer.

struct Body {
    x: vec2<f32>,
    previous: vec2<f32>,
    change: vec2<f32>,
    goal: vec2<f32>,
    mass: f32,
    damping: f32,
    weight: f32,
    pad: f32,
}

struct Instance {
    fill: vec4<f32>,
    border: vec4<f32>,
    // Offset and size of a glyph relative to its word.
    glyph: vec4<f32>,
    uv: vec4<f32>,
    node: u32,
    // How many instances before this one its nearest clipping box is. 0 if there is none.
    clip: u32,
    // Flow item that places the glyph, or NONE for a box.
    flow_item: u32,
    radius: f32,
    border_width: f32,
    shadow: f32,
    // Standard deviation of the backdrop blur.
    blur: f32,
    pad: f32,
}

struct Camera {
    // Screen pixel = world * zoom + pan.
    pan: vec2<f32>,
    size: vec2<f32>,
    pointer: vec2<f32>,
    zoom: f32,
    instances: u32,
}

const NONE = 0xffffffffu;

@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<storage, read> bodies: array<Body>;
@group(0) @binding(2) var<storage, read> flow_positions: array<vec2<f32>>;
@group(0) @binding(3) var<storage, read> instances: array<Instance>;
@group(0) @binding(4) var atlas: texture_2d<f32>;
@group(0) @binding(5) var atlas_sampler: sampler;
@group(0) @binding(6) var<storage, read_write> topmost: atomic<u32>;
// The canvas while it is blurred or shown, and the half blurred backdrop while boxes are drawn.
@group(1) @binding(0) var source: texture_2d<f32>;

// Left, top, right, bottom.
fn rect_of(node: u32) -> vec4<f32> {
    let n = node * 4u;
    return vec4(bodies[n].x.x, bodies[n + 1u].x.x, bodies[n + 2u].x.x, bodies[n + 3u].x.x);
}

fn distance_to_box(point: vec2<f32>, rect: vec4<f32>, radius: f32) -> f32 {
    let half_size = max((rect.zw - rect.xy) * 0.5, vec2(0.0));
    let corner = min(radius, min(half_size.x, half_size.y));
    let q = abs(point - (rect.xy + rect.zw) * 0.5) - half_size + corner;
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - corner;
}

fn coverage(distance: f32) -> f32 {
    return clamp(0.5 - distance * camera.zoom, 0.0, 1.0);
}

fn clip_coverage(world: vec2<f32>, index: u32) -> f32 {
    var visible = 1.0;
    var clip = index;
    while instances[clip].clip != 0u {
        clip -= instances[clip].clip;
        visible *= coverage(distance_to_box(world, rect_of(instances[clip].node), instances[clip].radius));
    }
    return visible;
}

const MOST_TAPS = 64.0;

// Gaussian blur of `source` along one axis. Every tap reads between two pixels, so it covers both.
fn blurred(pixel: vec2<f32>, axis: vec2<f32>, blur: f32) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let deviation = blur * camera.zoom;
    let taps = clamp(ceil(deviation * 1.5), 1.0, MOST_TAPS);
    let spacing = deviation * 3.0 / taps;
    var sum = textureSampleLevel(source, atlas_sampler, pixel / size, 0.0);
    var total = 1.0;
    for (var tap = 1.0; tap <= taps; tap += 1.0) {
        let offset = max(tap * spacing - 0.5, 0.0);
        let weight = spacing * exp(-0.5 * pow(offset / deviation, 2.0));
        sum += weight * textureSampleLevel(source, atlas_sampler, (pixel + axis * offset) / size, 0.0);
        sum += weight * textureSampleLevel(source, atlas_sampler, (pixel - axis * offset) / size, 0.0);
        total += 2.0 * weight;
    }
    return sum / total;
}

struct Fragment {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) index: u32,
}

@vertex
fn vertex(@builtin(vertex_index) corner_index: u32, @builtin(instance_index) index: u32) -> Fragment {
    let corner = vec2(f32(corner_index & 1u), f32(corner_index >> 1u));
    let instance = instances[index];
    var rect = rect_of(instance.node);
    if instance.flow_item != NONE {
        let origin = rect.xy + flow_positions[instance.flow_item] + instance.glyph.xy;
        rect = vec4(origin, origin + instance.glyph.zw);
    } else {
        let margin = 1.0 / camera.zoom + instance.shadow * 1.5;
        rect += vec4(-margin, -margin, margin, margin);
    }
    var out: Fragment;
    out.world = mix(rect.xy, rect.zw, corner);
    let ndc = (out.world * camera.zoom + camera.pan) / camera.size * 2.0 - 1.0;
    out.position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    out.uv = mix(instance.uv.xy, instance.uv.zw, corner) / vec2<f32>(textureDimensions(atlas));
    out.index = index;
    return out;
}

@fragment
fn fragment(in: Fragment) -> @location(0) vec4<f32> {
    let instance = instances[in.index];
    var color = vec4(0.0);
    if instance.flow_item != NONE {
        let alpha = instance.fill.a * textureSampleLevel(atlas, atlas_sampler, in.uv, 0.0).r;
        color = vec4(instance.fill.rgb * alpha, alpha);
    } else {
        let rect = rect_of(instance.node);
        let distance = distance_to_box(in.world, rect, instance.radius);
        let inner = distance + instance.border_width;
        let within = coverage(distance);
        let border = vec4(instance.border.rgb, 1.0) * instance.border.a;
        let fill = vec4(instance.fill.rgb, 1.0) * instance.fill.a;
        let paint = select(mix(border, fill, coverage(inner)), fill, instance.border_width == 0.0);
        color = paint * within;
        if instance.blur > 0.0 {
            color += blurred(in.position.xy, vec2(0.0, 1.0), instance.blur) * (within - color.a);
        }
        if instance.shadow > 0.0 {
            let lowered = in.world - vec2(0.0, instance.shadow * 0.35);
            let falloff = 1.0 - smoothstep(-instance.shadow, instance.shadow, distance_to_box(lowered, rect, instance.radius + instance.shadow * 0.5));
            color += vec4(vec3(0.10, 0.07, 0.04), 1.0) * (0.16 * falloff * (1.0 - within));
        }
    }
    return color * clip_coverage(in.world, in.index);
}

// Removes the sharp backdrop, before `fragment` puts the blurred one in its place.
@fragment
fn erase(in: Fragment) -> @location(0) vec4<f32> {
    let instance = instances[in.index];
    let within = coverage(distance_to_box(in.world, rect_of(instance.node), instance.radius));
    return vec4(within * clip_coverage(in.world, in.index));
}

// Covers the box and what its vertical blur reads above and below.
@vertex
fn backdrop_vertex(@builtin(vertex_index) corner_index: u32, @builtin(instance_index) index: u32) -> Fragment {
    let corner = vec2(f32(corner_index & 1u), f32(corner_index >> 1u));
    let instance = instances[index];
    let margin = vec2(1.0 / camera.zoom) + vec2(0.0, instance.blur * 3.0);
    let rect = rect_of(instance.node) + vec4(-margin, margin);
    var out: Fragment;
    out.world = mix(rect.xy, rect.zw, corner);
    let ndc = (out.world * camera.zoom + camera.pan) / camera.size * 2.0 - 1.0;
    out.position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
    out.index = index;
    return out;
}

@fragment
fn backdrop(in: Fragment) -> @location(0) vec4<f32> {
    return blurred(in.position.xy, vec2(1.0, 0.0), instances[in.index].blur);
}

struct Shown {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// One triangle over the whole viewport.
@vertex
fn show_vertex(@builtin(vertex_index) index: u32) -> Shown {
    let uv = vec2(f32((index << 1u) & 2u), f32(index & 2u));
    return Shown(vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
}

@fragment
fn show(in: Shown) -> @location(0) vec4<f32> {
    return textureSampleLevel(source, atlas_sampler, in.uv, 0.0);
}

// Paint order is front to back by index, so the highest index under the pointer wins.
@compute @workgroup_size(64)
fn hit(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= camera.instances || instances[id.x].flow_item != NONE {
        return;
    }
    var i = id.x;
    loop {
        if distance_to_box(camera.pointer, rect_of(instances[i].node), instances[i].radius) > 0.0 {
            return;
        }
        if instances[i].clip == 0u {
            break;
        }
        i -= instances[i].clip;
    }
    atomicMax(&topmost, id.x + 1u);
}
