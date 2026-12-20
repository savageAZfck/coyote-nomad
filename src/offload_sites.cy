// offload_sites.cy — resource-constrained scouts offload perception
// and path planning to nearby heavy-compute peers over coyote-apple's
// mesh and PCC strata:
//
//   mesh fn      -> treaty'd peer node (meshnode, HMAC auth + AES-256-GCM)
//   pcc fn       -> attested remote node (pccnode, verify-before-secrets)
//   pcc enc fn   -> ciphertext evaluation at the attested node; the node
//                   never sees plaintext coordinates or remote weights
//
// Start the two nodes, then run with the shared 32-byte-or-longer key:
//   COYOTE_MESH_KEY=nomad-test-key-32-bytes-minimum!!
//   COYOTE_MESH_HOST=127.0.0.1:9755
//   COYOTE_PCC_HOST=127.0.0.1:9722
//   coyote-apple run src/offload_sites.cy

cap mesh
cap pcc

param route_w: frozen f16[64, 64]

// offload to a nearby treaty'd peer node
mesh fn offload_route(x: f16[64]) -> f16[64] {
    x * 2.0 + x
}

// offload to an attested PCC-style node
pcc fn attested_plan(x: f16[64]) -> f16[64] {
    relu(x @ route_w) + x
}

// ciphertext evaluation at an attested node
pcc enc fn sealed_plan(x: f16[64]) -> f16[64] {
    x @ route_w
}

host fn main() -> i64 {
    let x = onehot(2, 64);
    let y_mesh = offload_route(x);
    let y_pcc = attested_plan(x);
    let y_enc = sealed_plan(x);
    print("mesh argmax", argmax(y_mesh));
    print("pcc argmax", argmax(y_pcc));
    print("pcc_enc argmax", argmax(y_enc));
    witness("offload_sites", argmax(y_mesh) * 64 + argmax(y_pcc));
    return 0;
}
