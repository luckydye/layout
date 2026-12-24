// The same algorithm as `layout_engine::cpu`, one entry point per phase of a solver step.
//
// Stiffness spans more than seven orders of magnitude, which single precision cannot factorise.
// Geometry, forces and the factor are therefore `Wide`: an unevaluated sum of two f32.

struct Range { start: u32, count: u32, }

struct Config {
    softening: f32,
    tolerance: f32,
    round_tolerance: f32,
    time_step: f32,
    regularisation: f32,
    // Always 0. The compiler cannot know, so it cannot simplify rounding errors away.
    zero: u32,
    // Where each table starts, in words of `plan`, `flows` or `values`.
    assembly_at: u32,
    updates_at: u32,
    partials_at: u32,
    substitutions_at: u32,
    terms_at: u32,
    chunks_at: u32,
    row_order_at: u32,
    variable_order_at: u32,
    islands_at: u32,
    variable_island_at: u32,
    items_at: u32,
    inverses_at: u32,
    sums_at: u32,
    flow_order_at: u32,
    awake_at: u32,
    levels_at: u32,
    max_steps: u32,
    pad: u32,
}

struct Row {
    variables: vec4<u32>,
    coefficients: vec4<f32>,
    compliance: f32,
    force_min: f32,
    force_max: f32,
    alternatives: u32,
    // 1 / (compliance + softening)
    inverse: vec2<f32>,
    goal: f32,
    pad: f32,
}

alias Wide = vec2<f32>;

struct RowState {
    remembered: Wide,
    force: Wide,
    error: Wide,
    // Change of the error over the whole step.
    slope: Wide,
    // Added to the goal of the row by line breaking.
    flow_goal: f32,
    stiffness: f32,
    is_selected: u32,
    pad: u32,
}

struct Body {
    x: Wide,
    previous: Wide,
    change: Wide,
    goal: Wide,
    mass: f32,
    damping: f32,
    weight: f32,
    pad: f32,
}

struct Island {
    done: u32,
    starts_round: u32,
    step: u32,
    length: f32,
    low: f32,
    high: f32,
}

struct Control {
    done: u32,
    step: u32,
    unsettled: atomic<u32>,
    // Compact islands that ran out of steps.
    failed: atomic<u32>,
    // Bits of the largest movement and violation per step. Positive floats order like integers.
    trace: array<array<atomic<u32>, 2>, 256>,
    islands: array<Island>,
}

const NONE = 0xffffffffu;
const LANES = 64u;
const PROBES = 16u;
// How exactly the length of a step is searched for, relative to the length.
const SEARCH_PRECISION = 1e-4;
// Per chunk: one sum per probe, then errors, movement and whether any row changes state.
const SUMS = 19u;
const ISLAND_WORDS = 13u;

@group(0) @binding(0) var<uniform> range: Range;
@group(0) @binding(1) var<uniform> config: Config;
@group(0) @binding(2) var<storage, read> rows: array<Row>;
@group(0) @binding(3) var<storage, read_write> row_states: array<RowState>;
@group(0) @binding(4) var<storage, read> plan: array<u32>;
@group(0) @binding(5) var<storage, read_write> values: array<Wide>;
@group(0) @binding(6) var<storage, read_write> bodies: array<Body>;
@group(0) @binding(7) var<storage, read> flows: array<u32>;
@group(0) @binding(8) var<storage, read_write> flow_positions: array<vec2<f32>>;
@group(0) @binding(9) var<storage, read_write> control: Control;

fn keep(value: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(value) ^ config.zero);
}

fn quick_sum(a: f32, b: f32) -> Wide {
    let sum = keep(a + b);
    return Wide(sum, b - keep(sum - a));
}

fn exact_sum(a: f32, b: f32) -> Wide {
    let sum = keep(a + b);
    let part = keep(sum - a);
    return Wide(sum, keep(a - keep(sum - part)) + keep(b - part));
}

fn exact_product(a: f32, b: f32) -> Wide {
    let product = keep(a * b);
    let a_high = bitcast<f32>(bitcast<u32>(a) & 0xfffff000u);
    let b_high = bitcast<f32>(bitcast<u32>(b) & 0xfffff000u);
    let a_low = keep(a - a_high);
    let b_low = keep(b - b_high);
    let error = keep(keep(keep(keep(a_high * b_high) - product) + keep(a_high * b_low)) + keep(a_low * b_high));
    return Wide(product, error + a_low * b_low);
}

fn add(a: Wide, b: Wide) -> Wide {
    let high = exact_sum(a.x, b.x);
    let low = exact_sum(a.y, b.y);
    let sum = quick_sum(high.x, high.y + low.x);
    return quick_sum(sum.x, sum.y + low.y);
}

fn multiply(a: Wide, b: Wide) -> Wide {
    let product = exact_product(a.x, b.x);
    return quick_sum(product.x, product.y + (a.x * b.y + a.y * b.x));
}

fn divide(a: Wide, b: Wide) -> Wide {
    let first = a.x / b.x;
    let rest = add(a, -multiply(b, Wide(first, 0.0)));
    let second = rest.x / b.x;
    let last = add(rest, -multiply(b, Wide(second, 0.0))).x / b.x;
    return add(quick_sum(first, second), Wide(last, 0.0));
}

fn wide(value: f32) -> Wide {
    return Wide(value, 0.0);
}

fn length_of(high: u32, low: u32) -> f32 {
    return add(bodies[high].x, -bodies[low].x).x;
}

fn row_error(index: u32) -> Wide {
    let row = rows[index];
    var sum = exact_sum(-row.goal, -row_states[index].flow_goal);
    for (var i = 0u; i < 4u; i++) {
        if row.coefficients[i] != 0.0 {
            sum = add(sum, multiply(bodies[row.variables[i]].x, wide(row.coefficients[i])));
        }
    }
    return sum;
}

fn row_slope(index: u32) -> Wide {
    let row = rows[index];
    var sum = wide(0.0);
    for (var i = 0u; i < 4u; i++) {
        if row.coefficients[i] != 0.0 {
            sum = add(sum, multiply(bodies[row.variables[i]].change, wide(row.coefficients[i])));
        }
    }
    return sum;
}

fn is_selected(index: u32) -> bool {
    let first = rows[index].alternatives;
    if first == NONE {
        return true;
    }
    var best = first;
    var best_error = row_error(first).x;
    for (var i = first + 1u; i < first + 4u; i++) {
        let error = row_error(i).x;
        if error > best_error {
            best = i;
            best_error = error;
        }
    }
    return best == index;
}

struct Response { force: Wide, is_active: bool, }

fn respond(index: u32, error: Wide) -> Response {
    let row = rows[index];
    let pull = add(multiply(row_states[index].remembered, wide(config.softening)), -error);
    let force = multiply(pull, row.inverse);
    if force.x <= row.force_min {
        return Response(wide(row.force_min), false);
    }
    if force.x >= row.force_max {
        return Response(wide(row.force_max), false);
    }
    return Response(force, true);
}

@compute @workgroup_size(64)
fn begin(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x == 0u {
        control.done = 0u;
        control.step = 0u;
        atomicStore(&control.unsettled, 0u);
        atomicStore(&control.failed, 0u);
    }
    if id.x < 256u {
        atomicStore(&control.trace[id.x][0], 0u);
        atomicStore(&control.trace[id.x][1], 0u);
    }
}

fn begin_body(i: u32) {
    let body = bodies[i];
    let dt = config.time_step;
    if dt > 0.0 {
        let velocity = multiply(add(body.x, -body.previous), wide(exp(-body.damping * dt)));
        bodies[i].goal = add(body.x, velocity);
        bodies[i].weight = body.mass / (dt * dt);
    } else {
        bodies[i].goal = body.x;
        bodies[i].weight = 0.0;
    }
    bodies[i].previous = body.x;
}

// Compact islands do this themselves.
@compute @workgroup_size(64)
fn begin_bodies(@builtin(global_invocation_id) id: vec3<u32>) {
    let variable = range.start + id.x;
    if id.x < range.count && plan[config.islands_at + plan[config.variable_island_at + variable] * ISLAND_WORDS + 2u] == 0u {
        begin_body(variable);
    }
}

struct Chunk { island: u32, row: u32, row_end: u32, variable: u32, variable_end: u32, }

fn chunk_at(index: u32) -> Chunk {
    let at = config.chunks_at + index * 5u;
    return Chunk(plan[at], plan[at + 1u], plan[at + 2u], plan[at + 3u], plan[at + 4u]);
}

fn row_at(place: u32) -> u32 {
    return plan[config.row_order_at + place];
}

fn variable_at(place: u32) -> u32 {
    return plan[config.variable_order_at + place];
}

@compute @workgroup_size(16)
fn break_lines(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= range.count {
        return;
    }
    let flow = range.start + id.x;
    let island = control.islands[plan[config.variable_island_at + flows[flow * 10u] * 4u]];
    if island.done == 1u || island.starts_round == 0u {
        return;
    }
    place_items(flow);
}

fn place_items(index: u32) {
    let flow = index * 10u;
    let base = flows[flow] * 4u;
    // Left, top, right and bottom.
    let padding = bitcast<vec4<f32>>(vec4(flows[flow + 1u], flows[flow + 2u], flows[flow + 3u], flows[flow + 4u]));
    let gap = vec2(bitcast<f32>(flows[flow + 5u]), bitcast<f32>(flows[flow + 6u]));
    let available = length_of(base + 2u, base) - padding.x - padding.z + 0.01;
    var cursor = vec2(0.0);
    var line_height = 0.0;
    for (var i = flows[flow + 7u]; i < flows[flow + 8u]; i++) {
        let item = config.items_at + i * 5u;
        let node = flows[item];
        var size = vec2(bitcast<f32>(flows[item + 1u]), bitcast<f32>(flows[item + 2u]));
        if node != NONE {
            let n = node * 4u;
            size = vec2(length_of(n + 2u, n), length_of(n + 3u, n + 1u));
        }
        if flows[item + 3u] == 1u || (cursor.x > 0.0 && cursor.x + size.x > available) {
            cursor = vec2(0.0, cursor.y + line_height + gap.y);
            line_height = 0.0;
        }
        let position = cursor + padding.xy;
        flow_positions[i] = position;
        let target_row = flows[item + 4u];
        if target_row != NONE {
            row_states[target_row].flow_goal = position.x;
            row_states[target_row + 1u].flow_goal = position.y;
        }
        cursor.x += size.x + gap.x;
        line_height = max(line_height, size.y);
    }
    row_states[flows[flow + 9u]].flow_goal = padding.y + cursor.y + line_height + padding.w;
}

var<workgroup> lane_errors: array<vec2<f32>, 64>;

// Updates the force of one row. Returns its violation and its imbalance.
fn measure_row(i: u32, remembers: bool) -> vec2<f32> {
    let error = row_error(i);
    let selected = is_selected(i);
    if remembers {
        row_states[i].remembered = select(wide(0.0), respond(i, error).force, selected);
    }
    row_states[i].error = error;
    row_states[i].is_selected = u32(selected);
    row_states[i].force = wide(0.0);
    row_states[i].stiffness = 0.0;
    if !selected {
        return vec2(0.0);
    }
    let row = rows[i];
    let response = respond(i, error);
    row_states[i].force = response.force;
    if response.is_active {
        row_states[i].stiffness = row.inverse.x;
    }
    var result = vec2(0.0);
    if row.compliance < 2e-8 && row.force_max > 1e29 {
        result.x = max(0.0, select(abs(error.x), -error.x, row.force_min == 0.0));
    }
    if sign(response.force.x) * sign(error.x) > 0.0 {
        result.y = abs(error.x);
    }
    return result;
}

@compute @workgroup_size(64)
fn measure(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let index = range.start + group.x;
    let chunk = chunk_at(index);
    let island = control.islands[chunk.island];
    var worst = vec2(0.0);
    if island.done == 0u {
        for (var i = chunk.row + lane; i < chunk.row_end; i += LANES) {
            worst = max(worst, measure_row(row_at(i), island.starts_round == 1u && island.step > 0u));
        }
    }
    lane_errors[lane] = worst;
    workgroupBarrier();
    if lane == 0u {
        for (var i = 1u; i < LANES; i++) {
            worst = max(worst, lane_errors[i]);
        }
        values[config.sums_at + index * SUMS + PROBES] = worst;
    }
}

@compute @workgroup_size(64)
fn factorise(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= range.count {
        return;
    }
    let index = range.start + id.x;
    if control.islands[plan[index * 9u + 8u]].done == 0u {
        factorise_entry(index);
    }
}

fn factorise_entry(index: u32) {
    let entry = index * 9u;
    let variable = plan[entry + 6u];
    let is_force = plan[entry + 7u] == 1u;
    var value = wide(0.0);
    if variable != NONE {
        let body = bodies[variable];
        if is_force {
            value = multiply(add(body.goal, -body.x), wide(body.weight));
        } else {
            value = exact_sum(body.weight, config.regularisation);
        }
    }
    for (var i = plan[entry + 4u]; i < plan[entry + 5u]; i++) {
        value = add(value, values[plan[config.partials_at + i]]);
    }
    for (var i = plan[entry]; i < plan[entry + 1u]; i++) {
        let term = config.assembly_at + i * 3u;
        let row = plan[term];
        var factor = row_states[row].force;
        if !is_force {
            factor = wide(row_states[row].stiffness);
        }
        value = add(value, multiply(factor, Wide(bitcast<f32>(plan[term + 1u]), bitcast<f32>(plan[term + 2u]))));
    }
    for (var i = plan[entry + 2u]; i < plan[entry + 3u]; i++) {
        let term = config.updates_at + i * 3u;
        let scaled = multiply(values[plan[term + 1u]], values[config.inverses_at + plan[term + 2u]]);
        value = add(value, -multiply(values[plan[term]], scaled));
    }
    values[index] = value;
    if variable != NONE && !is_force {
        values[config.inverses_at + variable] = divide(wide(1.0), value);
    }
}

@compute @workgroup_size(64)
fn substitute(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= range.count {
        return;
    }
    let index = range.start + id.x;
    let variable = plan[config.substitutions_at + index * 4u];
    if control.islands[plan[config.variable_island_at + variable]].done == 0u {
        substitute_variable(index);
    }
}

fn substitute_variable(index: u32) {
    let entry = config.substitutions_at + index * 4u;
    let variable = plan[entry];
    var value = values[plan[entry + 1u]];
    for (var i = plan[entry + 2u]; i < plan[entry + 3u]; i++) {
        let term = config.terms_at + i * 2u;
        value = add(value, -multiply(values[plan[term]], bodies[plan[term + 1u]].change));
    }
    bodies[variable].change = multiply(value, values[config.inverses_at + variable]);
}

var<workgroup> lane_switches: array<u32, 64>;

// Which of its force limits a row is at.
fn regime(i: u32, error: Wide) -> i32 {
    let response = respond(i, error);
    if response.is_active {
        return 0;
    }
    return select(1, -1, response.force.x <= rows[i].force_min);
}

// Returns 1 if the row changes state during the whole step.
fn find_slope(i: u32) -> u32 {
    let slope = row_slope(i);
    row_states[i].slope = slope;
    if row_states[i].is_selected == 0u {
        return 0u;
    }
    let error = row_states[i].error;
    return u32(regime(i, error) != regime(i, add(error, slope)));
}

@compute @workgroup_size(64)
fn find_slopes(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let index = range.start + group.x;
    let chunk = chunk_at(index);
    var switches = 0u;
    if control.islands[chunk.island].done == 0u {
        for (var place = chunk.row + lane; place < chunk.row_end; place += LANES) {
            switches |= find_slope(row_at(place));
        }
    }
    lane_switches[lane] = switches;
    workgroupBarrier();
    if lane == 0u {
        for (var i = 1u; i < LANES; i++) {
            switches |= lane_switches[i];
        }
        values[config.sums_at + index * SUMS + PROBES + 2u] = wide(f32(switches));
    }
}

// The energy is quadratic while no row reaches or leaves a limit, so the whole step is exact.
@compute @workgroup_size(64)
fn accept_exact(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = range.start + id.x;
    if id.x >= range.count || control.islands[index].done == 1u {
        return;
    }
    var switches = 0.0;
    for (var chunk = plan[config.islands_at + index * ISLAND_WORDS]; chunk < plan[config.islands_at + index * ISLAND_WORDS + 1u]; chunk++) {
        switches += values[config.sums_at + chunk * SUMS + PROBES + 2u].x;
    }
    if switches == 0.0 {
        control.islands[index].low = control.islands[index].high;
    }
}

// The first round spans many orders of magnitude, because flat directions ask for huge steps.
// Later rounds are evenly spaced between low and high.
fn probe_length(island: Island, k: u32) -> f32 {
    if island.low == 0.0 && island.high == 1.0 {
        return select(pow(8.0, f32(k) - f32(PROBES - 1u)), 0.0, k == 0u);
    }
    return island.low + (island.high - island.low) * (f32(k) / f32(PROBES - 1u));
}

fn row_energy_slope(i: u32, length: Wide) -> Wide {
    if row_states[i].is_selected == 0u {
        return wide(0.0);
    }
    let slope = row_states[i].slope;
    let error = add(row_states[i].error, multiply(slope, length));
    return -multiply(respond(i, error).force, slope);
}

fn body_energy_slope(i: u32, length: Wide) -> Wide {
    let body = bodies[i];
    let moved = multiply(body.change, length);
    var force = multiply(moved, wide(config.regularisation));
    if body.weight > 0.0 {
        force = add(force, multiply(add(add(body.x, moved), -body.goal), wide(body.weight)));
    }
    return multiply(force, body.change);
}

// Slope of the energy along the step at every probed length.
@compute @workgroup_size(16)
fn probe(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) k: u32) {
    let index = range.start + group.x;
    let chunk = chunk_at(index);
    let island = control.islands[chunk.island];
    if island.done == 1u || island.low == island.high {
        return;
    }
    let length = wide(probe_length(island, k));
    var sum = wide(0.0);
    for (var place = chunk.row; place < chunk.row_end; place++) {
        sum = add(sum, row_energy_slope(row_at(place), length));
    }
    for (var place = chunk.variable; place < chunk.variable_end; place++) {
        sum = add(sum, body_energy_slope(variable_at(place), length));
    }
    values[config.sums_at + index * SUMS + k] = sum;
}

var<workgroup> lane_sums: array<f32, 16>;

// One workgroup per island, one lane per probed length.
@compute @workgroup_size(16)
fn narrow(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let index = range.start + group.x;
    let island = control.islands[index];
    let is_searching = island.done == 0u && island.low != island.high;
    var sum = wide(0.0);
    if is_searching {
        let first = plan[config.islands_at + index * ISLAND_WORDS];
        let end = plan[config.islands_at + index * ISLAND_WORDS + 1u];
        for (var chunk = first; chunk < end; chunk++) {
            sum = add(sum, values[config.sums_at + chunk * SUMS + lane]);
        }
    }
    lane_sums[lane] = sum.x;
    workgroupBarrier();
    if lane != 0u || !is_searching {
        return;
    }
    control.islands[index] = narrow_search(island);
}

// Reads the slope at every probed length from `lane_sums`.
fn narrow_search(island: Island) -> Island {
    var next = island;
    let is_first = island.low == 0.0 && island.high == 1.0;
    if is_first && lane_sums[PROBES - 1u] <= 1e-4 * abs(lane_sums[0]) {
        next.low = island.high;
        next.length = 1.0;
        return next;
    }
    var k = 1u;
    while k < PROBES - 1u && lane_sums[k] <= 0.0 {
        k++;
    }
    next.low = probe_length(island, k - 1u);
    next.high = probe_length(island, k);
    let before = min(lane_sums[k - 1u], 0.0);
    let after = max(lane_sums[k], 0.0);
    let share = select(0.0, -before / (after - before), after > before);
    next.length = next.low + (next.high - next.low) * share;
    return next;
}

var<workgroup> lane_movement: array<f32, 64>;

fn move_body(i: u32, length: f32) -> f32 {
    let change = bodies[i].change;
    bodies[i].x = add(bodies[i].x, multiply(change, wide(length)));
    return abs(change.x);
}

@compute @workgroup_size(64)
fn move_bodies(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let index = range.start + group.x;
    let chunk = chunk_at(index);
    let island = control.islands[chunk.island];
    var movement = 0.0;
    if island.done == 0u {
        for (var place = chunk.variable + lane; place < chunk.variable_end; place += LANES) {
            movement = max(movement, move_body(variable_at(place), island.length));
        }
    }
    lane_movement[lane] = movement;
    workgroupBarrier();
    if lane == 0u {
        for (var i = 1u; i < LANES; i++) {
            movement = max(movement, lane_movement[i]);
        }
        values[config.sums_at + index * SUMS + PROBES + 1u] = wide(movement);
    }
}

@compute @workgroup_size(64)
fn conclude(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = range.start + id.x;
    if id.x >= range.count || control.islands[index].done == 1u {
        return;
    }
    let island = control.islands[index];
    var movement = 0.0;
    var errors = vec2(0.0);
    for (var chunk = plan[config.islands_at + index * ISLAND_WORDS]; chunk < plan[config.islands_at + index * ISLAND_WORDS + 1u]; chunk++) {
        let sums = config.sums_at + chunk * SUMS + PROBES;
        errors = max(errors, values[sums]);
        movement = max(movement, values[sums + 1u].x);
    }
    let next = conclude_step(island, movement, errors, control.step);
    if next.done == 0u {
        atomicAdd(&control.unsettled, 1u);
    }
    control.islands[index] = next;
}

fn conclude_step(island: Island, movement: f32, errors: vec2<f32>, step: u32) -> Island {
    atomicMax(&control.trace[min(step, 255u)][0], bitcast<u32>(movement));
    atomicMax(&control.trace[min(step, 255u)][1], bitcast<u32>(errors.x));
    let at_rest = movement <= config.tolerance && errors.y <= config.tolerance;
    let done = island.starts_round == 1u && island.step > 0u && at_rest;
    return Island(u32(done), u32(movement <= config.round_tolerance), island.step + 1u, 1.0, 0.0, 1.0);
}

@compute @workgroup_size(1)
fn advance() {
    if control.done == 0u {
        control.step += 1u;
        control.done = u32(atomicLoad(&control.unsettled) == 0u);
        atomicStore(&control.unsettled, 0u);
    }
}

var<workgroup> current: Island;
var<workgroup> partial_sums: array<Wide, 64>;
var<workgroup> partial_curvatures: array<f32, 64>;

// Closes the bracket (low == high) once the search is over.
fn newton_search(island: Island, slope: f32, curvature: f32) -> Island {
    var next = island;
    if slope <= 0.0 {
        next.low = island.length;
    } else {
        next.high = island.length;
    }
    let step = slope / curvature;
    // Any closer and rounding decides the sign of the slope. The next step makes up for the rest.
    // Both can be zero when nothing moves, and then there is nothing to divide.
    if slope == 0.0 || next.high - next.low <= SEARCH_PRECISION * next.high || abs(step) <= SEARCH_PRECISION * island.length {
        next.low = next.high;
        return next;
    }
    next.length = island.length - step;
    if next.length <= next.low || next.length >= next.high {
        // Flat directions ask for huge steps, so the middle is taken on a logarithmic scale.
        next.length = sqrt(max(next.low, next.high * 1e-6) * next.high);
    }
    return next;
}

// Solves one compact island completely. The levels are separated by barriers inside the workgroup,
// which are far cheaper than separate dispatches.
@compute @workgroup_size(64)
fn settle(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) lane: u32) {
    let index = plan[config.awake_at + group.x];
    let table = config.islands_at + index * ISLAND_WORDS;
    let row_start = plan[table + 3u];
    let row_end = plan[table + 4u];
    let variable_start = plan[table + 5u];
    let variable_end = plan[table + 6u];
    for (var i = variable_start + lane; i < variable_end; i += LANES) {
        begin_body(variable_at(i));
    }
    if lane == 0u {
        current = Island(0u, 1u, 0u, 1.0, 0.0, 1.0);
    }
    loop {
        storageBarrier();
        let island = workgroupUniformLoad(&current);
        if island.done == 1u || island.step >= config.max_steps {
            break;
        }
        if island.starts_round == 1u {
            for (var i = plan[table + 7u] + lane; i < plan[table + 8u]; i += LANES) {
                place_items(plan[config.flow_order_at + i]);
            }
            storageBarrier();
        }
        var errors = vec2(0.0);
        for (var i = row_start + lane; i < row_end; i += LANES) {
            errors = max(errors, measure_row(row_at(i), island.starts_round == 1u && island.step > 0u));
        }
        lane_errors[lane] = errors;
        storageBarrier();

        for (var level = plan[table + 9u]; level < plan[table + 10u]; level++) {
            let end = plan[config.levels_at + level * 2u + 1u];
            for (var i = plan[config.levels_at + level * 2u] + lane; i < end; i += LANES) {
                factorise_entry(i);
            }
            storageBarrier();
        }
        for (var level = plan[table + 11u]; level < plan[table + 12u]; level++) {
            let end = plan[config.levels_at + level * 2u + 1u];
            for (var i = plan[config.levels_at + level * 2u] + lane; i < end; i += LANES) {
                substitute_variable(i);
            }
            storageBarrier();
        }

        var switches = 0u;
        for (var i = row_start + lane; i < row_end; i += LANES) {
            switches |= find_slope(row_at(i));
        }
        lane_switches[lane] = switches;
        storageBarrier();
        workgroupBarrier();
        if lane == 0u {
            for (var i = 1u; i < LANES; i++) {
                switches |= lane_switches[i];
            }
            if switches == 0u {
                current.low = current.high;
            }
        }
        // Newton's method on the slope, which is piecewise linear and rising. It is exact as soon as
        // it lands on the right piece. Steps that leave the bracket are replaced by its middle.
        if workgroupUniformLoad(&current).low != 1.0 {
            for (var attempt = 0u; attempt < 40u; attempt++) {
                let search = workgroupUniformLoad(&current);
                if search.low == search.high {
                    break;
                }
                let length = wide(search.length);
                var sum = wide(0.0);
                var curvature = 0.0;
                for (var i = row_start + lane; i < row_end; i += LANES) {
                    let row = row_at(i);
                    if row_states[row].is_selected == 0u {
                        continue;
                    }
                    let slope = row_states[row].slope;
                    let response = respond(row, add(row_states[row].error, multiply(slope, length)));
                    sum = add(sum, -multiply(response.force, slope));
                    curvature += select(0.0, slope.x * slope.x * rows[row].inverse.x, response.is_active);
                }
                for (var i = variable_start + lane; i < variable_end; i += LANES) {
                    let variable = variable_at(i);
                    let change = bodies[variable].change.x;
                    sum = add(sum, body_energy_slope(variable, length));
                    curvature += change * change * (bodies[variable].weight + config.regularisation);
                }
                partial_sums[lane] = sum;
                partial_curvatures[lane] = curvature;
                workgroupBarrier();
                if lane == 0u {
                    for (var i = 1u; i < LANES; i++) {
                        sum = add(sum, partial_sums[i]);
                        curvature += partial_curvatures[i];
                    }
                    current = newton_search(search, sum.x, curvature);
                }
            }
        }

        let length = workgroupUniformLoad(&current).length;
        var movement = 0.0;
        for (var i = variable_start + lane; i < variable_end; i += LANES) {
            movement = max(movement, move_body(variable_at(i), length));
        }
        lane_movement[lane] = movement;
        workgroupBarrier();
        if lane == 0u {
            for (var i = 1u; i < LANES; i++) {
                movement = max(movement, lane_movement[i]);
                errors = max(errors, lane_errors[i]);
            }
            current = conclude_step(island, movement, errors, island.step);
        }
    }
    if lane == 0u && current.done == 0u {
        atomicAdd(&control.failed, 1u);
    }
}
