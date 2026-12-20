// blind_route.cy — sensitive mission routing in a Yao-garbleable
// reversible circuit, with compile-time noninterference and graded
// differential privacy on the served route class.
//
// The route triple (x, y, target) is mixed by an ARX bijection that
// lowers to a zero-garbage NOT/CNOT/Toffoli netlist and encrypts into
// garbled labels (`enc_rev`, 0 wrong-key collisions). The hidden
// mission weight `blind_w` stays secret; only the declassified route
// class leaves `infer_route`, while the served release uses calibrated
// randomized response under a fixed epsilon budget.
//
//   coyote-apple revcheck src/blind_route.cy
//   coyote-apple rev_emit src/blind_route.cy --json
//   coyote-apple prove src/blind_route.cy
//   coyote-apple therm src/blind_route.cy
//   coyote-apple enc_rev src/blind_route.cy --json
//   coyote-apple flow src/blind_route.cy
//   coyote-apple dp src/blind_route.cy
//   coyote-apple run src/blind_route.cy --cpu

// @budget garbage_bits 0
// @budget landauer_joules 0
// @enc rev route_blind
// @secret param:blind_w
// @declassify infer_route
// @dp budget epsilon=2.0 delta=1e-9
// @dp release rr mechanism=randomized_response epsilon=0.5 sensitivity=1 flip=0.3775406687981454
// @serve serve_route

param blind_w: frozen f16[8]

struct Route {
    x: i64,
    y: i64,
    target: i64,
}

rev host fn route_blind(st: Route, key: i64) -> Route {
    var x = st.x;
    var y = st.y;
    var target = st.target;

    let k = bitxor(rotl(key, 9), ror(key, 7));
    x += rotl(y, 11);
    y ^= k;
    target += ror(x, 5);
    x ^= rotl(target, 13);
    y += ror(k, 17);
    target ^= rotl(y, 7);
    x += ror(target, 19);
    y ^= rotl(x, 23);
    target += k;

    return Route { x: x, y: y, target: target };
}

fn infer_route(x: f16[8]) -> f16[8] {
    relu(x * blind_w) + x
}

host fn classify_route(x: f16[8]) -> i64 {
    let y = infer_route(x);
    return argmax(y);
}

// Randomized response, calibrated to epsilon=0.5.
host fn rr(q: i64) -> i64 {
    let u = rand();
    if u < 0.3775406687981454 {
        if q == 1 {
            return 0;
        }
        return 1;
    }
    return q;
}

host fn serve_route(x: f16[8]) -> i64 {
    let q = bitand(classify_route(x), 1);
    let a = rr(q);
    let b = rr(q);
    let c = rr(q);
    return a + b + c;
}

host fn main() -> i64 {
    let msg = Route { x: 4096, y: 0 - 2048, target: 777 };
    let ct = route_blind(msg, 424242);
    let pt = uncall route_blind(ct, 424242);

    var blind_ok = 0;
    if pt.x == msg.x && pt.y == msg.y && pt.target == msg.target {
        blind_ok = 1;
    }

    let x = onehot(2, 8);
    let cls = classify_route(x);
    let rel = serve_route(x);

    print("blind_route target", pt.target, "roundtrip", blind_ok);
    print("blind_route class", cls, "dp_release", rel);
    witness("blind_route", blind_ok);
    return blind_ok;
}
