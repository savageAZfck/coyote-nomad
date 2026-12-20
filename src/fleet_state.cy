// fleet_state.cy — reversible fleet state machine for the distributed
// world map, occupancy grid, and task-allocation registers.
//
// One `fleet_step` is a compiler-verified bijection on packed signed
// integers: world (map digest), occ (spatial occupancy grid summary),
// tasks (task allocation vector), and epoch (attestation counter).
// The compiler derives the exact inverse, so `uncall fleet_step` rewinds
// a sequence without a checkpoint or snapshot copy.
//
//   coyote-apple revcheck src/fleet_state.cy
//   coyote-apple rev_emit src/fleet_state.cy --json
//   coyote-apple prove src/fleet_state.cy
//   coyote-apple therm src/fleet_state.cy
//   coyote-apple run src/fleet_state.cy --cpu

// @budget garbage_bits 0
// @budget landauer_joules 0

struct FleetState {
    world: i64,
    occ: i64,
    tasks: i64,
    epoch: i64,
}

rev host fn fleet_step(st: FleetState, ctx: i64) -> FleetState {
    var world = st.world;
    var occ = st.occ;
    var tasks = st.tasks;
    var epoch = st.epoch;

    // packing / mixing of map, occupancy, task, and epoch registers
    world += rotl(occ, 7);
    world ^= bitxor(tasks, ctx);
    occ += ror(world, 11);
    occ ^= rotl(tasks, 17);
    tasks += rotl(world, 23);
    tasks ^= ror(occ, 29);
    epoch += 1;
    world ^= rotl(epoch, 5);
    occ ^= rotl(tasks, 31);
    tasks ^= ror(world, 13);

    return FleetState { world: world, occ: occ, tasks: tasks, epoch: epoch };
}

host fn main() -> i64 {
    let start = FleetState {
        world: 123456789,
        occ: -987654321,
        tasks: 424242,
        epoch: 0,
    };

    var ctxs: [i64] = [];
    push(ctxs, 17);
    push(ctxs, -91);
    push(ctxs, 2048);
    push(ctxs, 777777);
    push(ctxs, -333);
    push(ctxs, 65537);
    push(ctxs, 88);
    push(ctxs, -271828);

    // Forward mission steps (map fixes, occupancy updates, task handoffs).
    var cur = start;
    var k = 0;
    while k < len(ctxs) {
        cur = fleet_step(cur, ctxs[k]);
        k += 1;
    }
    print("fleet_state attested_after_fwd", cur.world, cur.occ, cur.tasks, cur.epoch);

    // Instant checkpoint-free rollback: uncall every step, newest first.
    var u = cur;
    var ku = len(ctxs);
    while ku > 0 {
        ku -= 1;
        u = uncall fleet_step(u, ctxs[ku]);
    }

    var max_abs_delta = 0;
    var dw = u.world - start.world;
    if dw < 0 { dw = 0 - dw; }
    if dw > max_abs_delta { max_abs_delta = dw; }
    var do = u.occ - start.occ;
    if do < 0 { do = 0 - do; }
    if do > max_abs_delta { max_abs_delta = do; }
    var dt = u.tasks - start.tasks;
    if dt < 0 { dt = 0 - dt; }
    if dt > max_abs_delta { max_abs_delta = dt; }
    var de = u.epoch - start.epoch;
    if de < 0 { de = 0 - de; }
    if de > max_abs_delta { max_abs_delta = de; }

    var ok = 0;
    if max_abs_delta == 0 { ok = 1; }
    print("fleet_state rollback_max_abs_delta", max_abs_delta, "exact", ok);
    witness("fleet_state_rollback", max_abs_delta);
    return ok;
}
