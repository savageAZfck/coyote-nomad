# S.Y.N.A.P.S.E swarm film

48-second 4K60 film for the S.Y.N.A.P.S.E drone-swarm launch post. It is
generated from source in `render_swarm.rs` and `audio.rs` with the shared
pure-Rust graphics core in `gfx.rs`, backplates in `assets/`, and font
atlases in `fonts/`. There is no Python, no CUDA, and no external video
editor.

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
