# S.Y.N.A.P.S.E and COYOTE-NOMAD films

Two 48-second 4K60 films in one visual system. Both are generated from
pure Rust source with the shared graphics core in `gfx.rs`, backplates in
`assets/`, font atlases in `fonts/`, and the procedural soundtrack in
`audio.rs`. There is no Python, no CUDA, and no external video editor.

- `render_swarm.rs` — S.Y.N.A.P.S.E drone-swarm launch film.
- `render_nomad.rs` — COYOTE-NOMAD mesh OS film.

Scenes:

| Time | Scene |
|---|---|
| 0:00 | The house of cards: Python wrappers, CUDA/DPDK, GC pauses; then stripped out for `.cy` + pure Rust |
| 0:05 | Zero allocations: 0 heap allocations over 1,024 live ticks |
| 0:10.5 | Instant reflexes: 0.214 ms median tick, ~5,800 packets/s on a fanless MacBook Air |
| 0:16 | Reversible math: forward and bit-exact `.cy` inverse, max \|DELTA\| 0.000000 |
| 0:21 | Time travel (`uncall`): 372 spoofed/adversarial packets, rewound and erased |
| 0:27 | Silicon parity: Apple Neural Engine vs Metal GPU, 0.0 difference |
| 0:32.5 | Fail-closed: proof receipt panel and `ALL COYOTE-NOMAD PROOFS PASSED` |
| 0:38 | The swarm: 16 drones, reversible math, three stat cards |
| 0:43.5 | `S.Y.N.A.P.S.E.` end card and repository URL |

## Rebuild

Run from this directory (`film/`):

```sh
rustc -O render_swarm.rs -o build/swarm_film
./build/swarm_film build/sypnapse_swarm_film_4k60.mp4 3840 2160 60 48
```

The renderer finds `ffmpeg` from `FFMPEG` or the local install paths. On this
Mac it used the imageio-ffmpeg binary. `FFMPEG=/path/to/ffmpeg` overrides it.

The soundtrack is synthesized at render time by `audio.rs` (48 kHz stereo
AAC, 256 kb/s). Preview stills:

```sh
./build/swarm_film stills /tmp/swarm_stills 1920 1080
```

## Receipt

Measured on the Apple M4 (10 cores, 16 GB) host in the final render:

- 48.00 s, 3840x2160, 60 fps, H.264 High, yuv420p, bt709.
- AAC stereo 48 kHz, mean volume -18.0 dB, max volume -4.9 dB.
- 2,880 frames rendered with 6 workers in 184.5 s.
- File size 243 MB (42.1 Mb/s video).
- SHA-256: `e498ffc36e8606b6859befbda7964661320c518dd61e92e242a20904967866c5`
- Desktop copy: `/Users/adamclark/Desktop/SYNAPSE_Swarm_Film_4K60_2026.mp4`.

All on-screen numbers follow the launch copy and the verified coyote-nomad
proof harness (0 allocations, 0.214 ms median tick, ~5,800 packets/s, 372
adversarial packets, max \|DELTA\| 0, ANE/Metal parity 0.0). The 32-node
signed-consensus proof suite lives in the parent directory.

## COYOTE-NOMAD mesh OS film

Scenes: no cloud / no leader / no Python hook; 22/32 signed Ed25519
consensus and quarantine ring; 32 live encrypted UDP node processes;
reversible fleet state (`fleet_state.cy`, 6,494 gates, 0 garbage bits,
max \|DELTA\| 0.000000); delay-tolerant relay timeline (36 held across the
partition, 86/86 delivered); ANE/Metal parity 0.0 plus Secure Enclave
P-256 attestation; fail-closed proof panel (`ALL COYOTE-NOMAD PROOFS
PASSED`); 32-node summary cards; `coyote-nomad` end card and repository
URL.

```sh
rustc -O render_nomad.rs -o build/nomad_film
./build/nomad_film build/coyote_nomad_film_4k60.mp4 3840 2160 60 48
```

Final render receipt on the Apple M4 host:

- 48.00 s, 3840x2160, 60 fps, H.264 High, yuv420p, bt709.
- AAC stereo 48 kHz, mean volume -18.0 dB, max volume -4.9 dB.
- 2,880 frames rendered with 6 workers in 244.6 s.
- File size 238 MB (41.3 Mb/s video).
- SHA-256: `9b52350fbc51385f18a5713165e2356108956287783164b45ed6b59c342c10eb`
- Desktop copy: `/Users/adamclark/Desktop/COYOTE-NOMAD_Film_4K60_2026.mp4`.
