// offload.cy — local perception and path-planning kernels on bare
// Apple silicon. `fn` lowers to MIL/HWX on the Neural Engine and
// `gpu fn` to Metal shaders. No CoreML is used.
//
// `oracle` runs the organism once on silicon (ANE + Metal) and once
// on the CPU reference evaluator and requires identical return value,
// witness count, and tensor outputs.
//
//   coyote-apple run src/offload.cy
//   coyote-apple oracle src/offload.cy --json
//   coyote-apple bench src/offload.cy --runs 1

param route_w: frozen f16[64, 64]
param route_b: frozen f16[64]

// local Apple Neural Engine perception kernel
fn perception(x: f16[64]) -> f16[64] {
    relu(x @ route_w) + route_b
}

// local Metal GPU path-planning kernel
gpu fn path_plan(x: f16[64]) -> f16[64] {
    relu(x @ route_w) + x * 0.5 + route_b
}

host fn main() -> i64 {
    let x = onehot(2, 64);
    let y_ane = perception(x);
    let y_gpu = path_plan(x);
    print("ane argmax", argmax(y_ane));
    print("gpu argmax", argmax(y_gpu));
    witness("offload", argmax(y_ane) * 64 + argmax(y_gpu));
    return 0;
}
