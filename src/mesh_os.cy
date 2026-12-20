// mesh_os.cy — fixed-integer 32-node delay-tolerant gossip kernel.
//
// A ring of 32 nodes carries a mission update that starts at node 0.
// Ticks 4..9 sever both ring edges between the halves {0..15} and
// {16..31}. Nodes keep gossiping inside their component; after heal
// (tick 10) the update floods across the restored edges. The kernel
// checks that all 32 nodes converge and emits its trace as witnesses.
//
// The Rust transport plugin (`src/transport.rs`) implements the
// authenticated UDP/frame path and the sub-millisecond tick engine
// under the same dynamic partition/heal schedule.
//
//   coyote-apple run src/mesh_os.cy --cpu

host fn main() -> i64 {
    let n = 32;
    var st: [i64] = [];
    var ns: [i64] = [];
    var i = 0;
    while i < n {
        push(st, 0);
        push(ns, 0);
        i += 1;
    }
    st[0] = 777;

    var tick = 0;
    var healed = 0;
    while tick < 48 {
        i = 0;
        while i < n {
            var m = st[i];

            // left ring edge (i-1 -> i); cut 15-16 and 31-0 in partition
            let li = (i + 31) % 32;
            var cut_l = 0;
            if tick >= 4 && tick < 10 {
                if i == 16 { cut_l = 1; }
                if i == 0 { cut_l = 1; }
            }
            if cut_l == 0 {
                let lv = st[li];
                if lv > m { m = lv; }
            }

            // right ring edge (i -> i+1); cut 15-16 and 31-0 in partition
            let ri = (i + 1) % 32;
            var cut_r = 0;
            if tick >= 4 && tick < 10 {
                if i == 15 { cut_r = 1; }
                if i == 31 { cut_r = 1; }
            }
            if cut_r == 0 {
                let rv = st[ri];
                if rv > m { m = rv; }
            }

            ns[i] = m;
            i += 1;
        }
        i = 0;
        while i < n {
            st[i] = ns[i];
            i += 1;
        }
        if tick == 10 { healed = 1; }
        tick += 1;
    }

    var converged = 0;
    var delivered = 0;
    i = 0;
    while i < n {
        if st[i] == 777 {
            delivered += 1;
        }
        i += 1;
    }
    if delivered == n { converged = 1; }

    witness("mesh_discover", n);
    witness("mesh_partition", 6);
    witness("mesh_heal", healed);
    witness("mesh_converged", converged);

    print("mesh_os nodes", n, "partition_ticks", 6, "heal_tick", 10);
    print("mesh_os delivered", delivered, "converged", converged);
    return converged;
}
