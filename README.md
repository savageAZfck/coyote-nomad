# coyote-nomad

A decentralized, jam-resistant autonomous mesh OS for disconnected fleets:
drones, underwater vehicles, and field robots operating with no GPS, no
satellite link, and no reliable RF. The design has zero cloud, zero
central ground station, and zero Python.

The repository is an out-of-tree plugin and `.cy` application built on
`coyote-apple` through `COYOTE_PLUGIN_SRC` and its sibling `../coyote`.
It deploys as a standalone `nomad node` daemon over any IP link, with
fail-closed key provisioning, AES-256-GCM encrypted frames, authenticated
mesh traffic, and a persistent offline hash-chained ledger. See
**Deploy a node** and **Deployment limits**.


`make prove` passed on this host (exit 0). The last run printed
`ALL COYOTE-NOMAD PROOFS PASSED` and wrote
`witness/nomad_certificate.json`.

## Deploy a node

Create a mesh key once per fleet (32 random bytes, hex, mode 0600):

```sh
nomad keygen --out /etc/nomad/mesh.hex
```

Start a node. Each node needs a unique id in 0..31, a UDP listen address,
and its peers as `id@host:port`:

```sh
export NOMAD_MESH_KEY_FILE=/etc/nomad/mesh.hex
nomad node --id 0 --listen 0.0.0.0:9750 \
  --peers 1@10.0.0.11:9750,2@10.0.0.12:9750 \
  --ledger /var/lib/nomad/node0.jsonl
```

Send a store-and-forward bundle to another node through that node:

```sh
nomad send --id 0 --to 2 --via 127.0.0.1:9750 \
  --bundle 42 --data "hold until link returns" --ttl 200
```

Nodes exchange encrypted SYNC frames every tick and adopt newer state
versions. DATA frames are held in a fixed store and retried every tick
until the destination acknowledges them. The ledger is append-only,
survives restart, and verifies with `nomad verify-chain <file>`. No key
is built in: `NOMAD_MESH_KEY` or `NOMAD_MESH_KEY_FILE` is required and
commands fail closed without it. Run the same key over UDP links carried
by WiFi, Ethernet, LTE, satellite terminals, or radio IP bridges.

## Layout

| Path | Role |
|---|---|
| `src/transport.rs` | Rust plugin (`COYOTE_PLUGIN_SRC`): fixed-memory frame codec, CRC32 + HMAC-SHA256, per-source replay window, UDP loopback transport, 32-node store-and-forward delay-tolerant mesh simulation, Byzantine quorum test, reversible fleet rollback mirror, hash-chained witness ledger, `nomad` CLI |
| `src/mesh_os.cy` | Pure `.cy` 32-node ring gossip kernel with a partition/heal window and witness receipts |
| `src/consensus.cy` | Leaderless quorum integer model for 32 nodes / 10 Byzantine; emits the 8-tag witness protocol checked by `conform` |
| `src/fleet_state.cy` | `rev host fn` bijection over world map, occupancy grid, task allocation, and epoch; exact `uncall` rollback |
| `src/blind_route.cy` | Reversible ARX mission-routing circuit (`enc_rev`), secret weight noninterference (`flow`), and calibrated differential privacy (`dp`) |
| `src/offload.cy` | Local Apple Neural Engine `fn` perception kernel and Metal `gpu fn` path-planning kernel for silicon parity |
| `src/offload_sites.cy` | Scout offload to treaty'd mesh peer, attested PCC node, and ciphertext evaluation at that PCC node; explicit `cap mesh` / `cap pcc` declarations |
| `src/se_attest.swift` | macOS Secure Enclave P-256 helper (`nomad-se`): creates/loads the hardware key, signs PCC nonces, verifies signatures |
| `patches/coyote-apple-pcc-se.patch` | Idempotent patch applied by `make build`: Secure Enclave attestation in `pccnode` and client-side signature verification (fail closed) |
| `specs/nomad.mps` | Multiparty session type: discovery, relay, task auction, sensor fusion, quorum, commit, heal, with an awarded/denied choice that reconverges |
| `specs/nomad_trace.jsonl` | Conforming 11-message fleet trace |
| `specs/nomad.cyproto` | Witness-chain protocol automaton for `conform` |
| `specs/nomad_bad*` | Deliberate negative fixtures: unprojectable session type, off-protocol trace, wrong witness order |
| `tests/prove_nomad.sh` | Fail-closed verification suite |
| `Makefile` | `make build`, `make prove`, `make clean` |
| `PROP_LICENSE.txt` | Source-available license (non-commercial evaluation; no warranty) |

## Build and run

Prerequisites:

- macOS on Apple silicon for the ANE and Metal checks.
- Rust/Cargo with the dependency cache available (`cargo build --offline`).
- `/Users/adamclark/coyote-apple` (or `COYOTE_APPLE=...`) and its sibling
  `/Users/adamclark/coyote`. The plugin compiles inside `coyote-apple`'s
  binary crate with `COYOTE_PLUGIN_SRC=$PWD/src/transport.rs` and a separate
  `CARGO_TARGET_DIR=$PWD/target`.
- `bash`, `awk`, and `perl` for the proof script. No Python is used anywhere.
- macOS Swift toolchain (`swiftc`) to build `bin/nomad-se`, the Secure Enclave helper.

```sh
make build     # builds coyote-apple with the plugin, installs bin/nomad
make prove     # builds, runs all positive and negative checks, writes certificate
```

`bin/nomad` is a build artifact and is gitignored. Unknown plugin verbs fall
through to the underlying `coyote-apple` verbs, so `nomad run ...`,
`nomad sessions ...`, `nomad revcheck ...`, and the rest work.

### CLI

```text
nomad sim [--ledger path]             32-node dynamic partition/heal mesh simulation
nomad partition-test [--ledger path]  asserts split state, held bundles, heal convergence
nomad byzantine-test [--ledger path]  32 nodes, 10 malicious, quarantine, rollback, re-converge
nomad verify-chain [file]             verify an offline SHA-256 hash-chained witness ledger
nomad certify [--out path]            run core checks, write witness/nomad_certificate.json
nomad transport-test [--emit-frame f] UDP loopback + tamper/CRC/HMAC/replay fail-closed checks
nomad verify-frame <file>             verify one raw authenticated frame; non-zero on failure
nomad keygen [--out path]              create a 32-byte mesh key (0600)
nomad node --id N --listen h:p --peers id@h:p,... --ledger path
                                      real UDP mesh daemon with encrypted frames
nomad send --id N --to M --via h:p [--data TEXT] [--ttl N] [--bundle ID]
                                      send one store-and-forward bundle
```

Default ledger paths are `witness/nomad_sim.jsonl`,
`witness/nomad_partition.jsonl`, and `witness/nomad_byzantine.jsonl`.

## Measured receipts

Measured on the Apple silicon host in release mode during the final
`make prove` run. The certificate is regenerated on each run; timings vary
slightly by machine and load.

### Transport, mesh tick, and delay-tolerant routing

| Measurement | Value |
|---|---|
| Hot-loop heap allocations over 2400 ticks | **0** (`ALLOC_COUNT` delta with `COUNTING` around each tick) |
| p50 tick latency | **0.217083 ms** (certificate; proof run receipt 0.224125 ms) |
| p99 / max / mean tick latency | 0.33525 ms / 0.482917 ms / 0.208591 ms |
| Multi-hop topology | 32 nodes, ring + chords; chords drop/return dynamically; ticks 420..919 split `{0..15}` and `{16..31}`; heal at tick 920 |
| Bundles originated / delivered | 86 / 86, 0 pending; 6583 simulated link-loss drops |
| Authentication failures / replay rejects | 0 / 0 in the honest run |
| Final mesh state | version 2, digest `0xa77e0002`; state and routes converged |
| Frame checks (`transport-test`) | valid 1, CRC reject 1, HMAC reject 1, wrong-key reject 1, replay reject 2, UDP round-trip 1, UDP replay reject 1, UDP tamper reject 1 |
| Partition receipts | pre-heal: left minimum version 2, right maximum version 1; 36 bundles held; 34/70 delivered before heal; after heal: 86/86 delivered, converged |

The simulation routes every sync and bundle frame through the same
`Frame::encode` / `Frame::decode` path (CRC32 + HMAC-SHA256 + replay window)
inside the measured tick. The real UDP socket path is exercised separately by
`transport-test` on `127.0.0.1`.

### Byzantine quorum, quarantine, rollback

| Measurement | Value |
|---|---|
| Nodes / malicious / honest / quorum | 32 / 10 / 22 / 22 (`f < n/3`: 10 < 10.67) |
| Canonical honest votes | 22 |
| Detected malicious peer IDs | 10, exact match to expected IDs (2, 5, ..., 29) |
| Capabilities revoked / malicious cap mask zero | 10 / true (honest masks intact) |
| Consensus rounds committed / corrupted | 5 / **0** |
| `uncall` rollback max absolute delta | **0** (exact state and attestation match) |
| Re-convergence of honest views | true |
| Byzantine ledger | 33 entries: 1 attestation, 1 uncall_rollback, 10 byzantine_quarantine, 10 capability_revoke, 5 quorum_commit, 5 task_handoff, 1 partition_heal |

### Session types and consensus kernel

- `sessions specs/nomad.mps --trace specs/nomad_trace.jsonl`: all four roles
  projected and consumed their local types; 11 messages, must complete; pass.
- `conform src/consensus.cy specs/nomad.cyproto`: 8 witness events matched.
- `src/consensus.cy`: 32 nodes, 10 malicious, 22 honest, 22 canonical votes,
  canonical commit 1, 10 quarantined, 0 corrupted commits, rollback delta 0.
- `src/mesh_os.cy`: 32 nodes, 6 partition ticks, heal at tick 10, 32/32
  delivered, converged.

### Reversible fleet state (`src/fleet_state.cy`)

| Check | Receipt |
|---|---|
| `revcheck` | `fleet_step ↔ fleet_step_inv`, max \|Δ\| **0.000000** |
| `rev_emit` | **6494 gates** (2 NOT, 4212 CNOT, 2280 Toffoli), 1984 wires, `garbage_bits_max` **0** |
| `therm` | `gates 6494 garbage 0 bits Landauer 0.000e0 J`, pass |
| `prove` (all inputs) | pass, **419 ms** in the proof run (< 15000 ms budget) |
| `run` rollback | `rollback_max_abs_delta 0 exact 1` |

### Blind mission routing (`src/blind_route.cy`)

| Check | Receipt |
|---|---|
| `revcheck` | `route_blind ↔ route_blind_inv`, max \|Δ\| **0.000000** |
| `rev_emit` | **7827 gates** (0 NOT, 4977 CNOT, 2850 Toffoli), 2112 wires, `garbage_bits_max` **0** |
| `prove` (all inputs) | pass, **456 ms** (< 15000 ms budget) |
| `enc_rev` | faithful true, inverse_labels true, 128-bit labels, 85416 table entries, wrong-key label collisions **0**, verdict pass |
| `flow` | pass; only declassification is `infer_route`; `main` return public |
| `dp` | randomized response ε=0.5 × 3 composed sequentially to **ε=1.5** ≤ budget ε=2.0; pass |
| `run` | target 777, round trip 1 |

### Silicon and remote offload

- Local ANE + Metal `oracle src/offload.cy --json`: **verdict pass**,
  `ane_return 0`, `cpu_return 0`, `ane_witness 1`, `cpu_witness 1`; ANE
  argmax 54, GPU argmax 54. No CoreML is used by this repository;
  `coyote-apple` lowers `fn` to MIL/HWX and `gpu fn` to Metal.
- Remote sites (`src/offload_sites.cy`, loopback `meshnode` + `pccnode`,
  HMAC auth + AES-256-GCM wire): mesh argmax 2, PCC argmax 2, ciphertext PCC
  argmax 63; 7 witness entries including remote `mesh-exec` and `pcc-exec`
  entries on the local chain.
- Capability policy: `--allow=mesh,pcc` reports 2 capabilities and passes;
  `--deny=pcc` and `--pure` exit non-zero.
- PCC attestation is hardware-backed by the Mac's Secure Enclave:
  `nomad-se` creates/loads a P-256 Secure Enclave key (blob at
  `~/.coyote-nomad/se_pcc.key`, mode 0600), `pccnode` signs the nonce
  challenge, and the client verifies the signature before any secrets
  cross. Both `attested_plan` and `sealed_plan` runs printed
  `attestation=secure-enclave-p256 fingerprint=575f2a1823d424ac63b236f5f2605f4f1933b7988c3a2f479fe5c9901a19c8b6`.
  Tampered messages and software-loopback attestations are refused. Pin a
  fleet key with `COYOTE_PCC_SE_FINGERPRINT`.

### Deployed multi-process nodes (`nomad node`, `nomad send`)

- Two separate OS processes over UDP loopback with key-file provisioning
  and AES-256-GCM encrypted frames: state converged to version 2, digest
  `0xa77e0002`; bundle 9 was held while the destination was down, then
  delivered and acknowledged after the destination node started; the
  destination ledger verified with `bundle_delivered`.
- The destination node was stopped and restarted on the same ledger.
  The chain stayed valid, entry count grew, and bundle 10 was delivered.
- Wrong-key traffic is rejected by the live node. Missing-key runs fail
  closed with a non-zero exit. Key files are mode 0600.
- Live 32-process UDP Byzantine quorum: ten malicious node processes
  sent equivocating votes. All 22 honest nodes detected exactly peers
  2, 5, 8, ..., 29, revoked their capabilities, committed round 0 with
  22 canonical votes and 0 corrupted commits, and wrote hash-chained
  ledgers (10 quarantine, 10 cap revoke, 1 commit).
- Fleet rollback in `byzantine-test` runs the compiler-derived inverse
  `fleet_step_inv` from `src/fleet_state.cy` inside the coyote VM. The
  Rust mirror is removed.

### Witness ledgers and certificate

| Ledger | Entries | Head (SHA-256) |
|---|---|---|
| Sim | 89 (1 partition_start, 1 partition_heal, 87 task_handoff) | `d384e8a018d53e9d24501e57b4e6dab6faf95b79fccefc2ed3a87af0faed0911` |
| Partition | 89 | `d384e8a018d53e9d24501e57b4e6dab6faf95b79fccefc2ed3a87af0faed0911` |
| Byzantine | 33 (counts above) | `8a889e33a45764fcf0122e3d7dfefadbd74599733667f17f1cc33932fa643a32` |

`witness/nomad_certificate.json` has `"schema": "nomad-cert-v1"`,
`"ok": true`, the measured values above, and SHA-256 hashes of the source,
specs, Makefile, and proof script. Certificate source hashes are bound to
the files as committed.

## Fail-closed negative tests

Each of these must exit non-zero; `tests/prove_nomad.sh` aborts if any
unexpectedly succeeds.

1. Tampered frame payload (CRC mismatch) via `nomad verify-frame`.
2. Tampered frame MAC (HMAC mismatch) via `nomad verify-frame`.
3. Tampered witness-ledger tick via `nomad verify-chain`.
4. Wrong witness-protocol order via `nomad conform`.
5. Unprojectable session-type choice via `nomad sessions`.
6. Fleet trace off the projected session type via `nomad sessions`.
7. Noninterference leak (removed `@declassify`) via `nomad flow`.
8. Differential-privacy budget overrun (`epsilon=1.0` with composed 1.5)
   via `nomad dp`.
9. Unauthorized capability (`pcc` denied) via `nomad caps --deny=pcc`.
10. Any declared capability under `--pure` via `nomad caps --pure`.

## Deployment limits

- The wire daemon is real: separate processes, real UDP sockets, real
  AES-256-GCM encryption, real persistence. The 32-node density simulation
  and its 0.5 ms p50 number are deterministic in-memory tests on this
  host. They are not a hard real-time guarantee and not a measurement on
  32 radios.
- RF hardware, antennas, jamming waveforms, and GPS-denied navigation
  were not tested here. The daemon runs over any IP link that carries UDP,
  including radio IP bridges.
- The original 32-node in-process adversary model still runs as
  `byzantine-test`. The live quorum now runs across 32 UDP node processes
  with real encrypted vote frames. Neither is a proof against adaptive
  network adversaries.
- ANE/Metal parity is verified locally by `oracle`. Remote PCC
  attestation is a P-256 signature from a Secure Enclave resident key on
  this Mac, verified by the client before secrets cross. It is
  hardware-backed key attestation, not a TPM-style measured-boot quote:
  macOS does not expose a third-party remote attestation certificate
  chain for Secure Enclave keys, so fleet identity needs a pinned
  `COYOTE_PCC_SE_FINGERPRINT`. `pcc enc fn` is witness-chained but not
  part of an oracle CPU-parity claim. Reversible garbled evaluation is
  covered separately by `enc_rev`.
- `src/blind_route.cy` uses synthetic coordinates and frozen default
  weights. It is not a trained perception model.
- `witness/*.jsonl` and `witness/*.json` are generated artifacts and are
  gitignored; run `make prove` or the CLI verbs to recreate them. `bin/`
  and `target/` are build outputs.
- No external security audit has been performed. The license in
  `PROP_LICENSE.txt` is source-available, not OSI-approved open source;
  review it before commercial use.
- Not certified for weapons, aviation, or safety-critical control.
