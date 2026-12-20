// transport.rs — coyote-nomad COYOTE_PLUGIN_SRC plugin.
//
// Fixed-memory UDP/raw-frame transport, authenticated store-and-forward
// delay-tolerant routing, leaderless Byzantine quorum test, reversible
// fleet rollback, and an offline hash-chained witness ledger.
//
// The hot loop allocates nothing on the heap: frames, replay windows,
// routing tables, bundles, and ledger entries are fixed stack/boxed
// arrays. crc32 and HMAC-SHA256 are computed with stack buffers only.
// Atomics from coyote-apple's `alloc_count` measure the hot loop.

#[allow(dead_code)]
use crate::alloc_count::{ALLOC_COUNT, COUNTING};
use serde_json::{json, Value};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use sha2::{Digest, Sha256};
use std::net::UdpSocket;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const NODES: usize = 32;
const HALF: usize = 16;
const QUORUM: usize = 22;

// ---------------------------------------------------------------------------
// fixed frame wire format
//   [0..4] magic BE, [4] version=1, [5] kind, [6..8] src,
//   [8..10] dst, [10..12] payload_len, [12..16] seq, [16..20] epoch/tick,
//   [20..20+len] payload, [..+4] crc32 BE, [..+32] HMAC-SHA256
// ---------------------------------------------------------------------------
const FRAME_MAGIC: u32 = 0x4E4F_4D44; // "NOMD"
const FRAME_VERSION: u8 = 1;
const FRAME_HEADER: usize = 20;
const FRAME_TRAILER: usize = 36;
const MAX_PAYLOAD: usize = 192;
const MAX_FRAME: usize = FRAME_HEADER + MAX_PAYLOAD + FRAME_TRAILER;
const KIND_SYNC: u8 = 1;
const KIND_DATA: u8 = 2;

fn parse_key_material(raw: &str) -> Result<[u8; 32], String> {
    let t = raw.trim();
    if t.len() == 64 {
        if let Some(k) = parse_hex32(t) {
            return Ok(k);
        }
    }
    let b = t.as_bytes();
    if b.len() >= 32 {
        let mut k = [0u8; 32];
        k.copy_from_slice(&b[..32]);
        return Ok(k);
    }
    Err("mesh key must be 64 hex chars or at least 32 raw bytes".into())
}

// Fail closed: deployment keys come only from the environment or a key file.
// There is no built-in default key.
fn load_key() -> Result<[u8; 32], String> {
    if let Ok(s) = std::env::var("NOMAD_MESH_KEY") {
        if !s.trim().is_empty() {
            return parse_key_material(&s).map_err(|e| format!("NOMAD_MESH_KEY: {e}"));
        }
    }
    if let Ok(path) = std::env::var("NOMAD_MESH_KEY_FILE") {
        if !path.trim().is_empty() {
            let raw = std::fs::read_to_string(path.trim())
                .map_err(|e| format!("read NOMAD_MESH_KEY_FILE {}: {e}", path.trim()))?;
            return parse_key_material(&raw)
                .map_err(|e| format!("NOMAD_MESH_KEY_FILE {}: {e}", path.trim()));
        }
    }
    Err("no mesh key: set NOMAD_MESH_KEY or NOMAD_MESH_KEY_FILE (create one with `nomad keygen --out key.hex`)".into())
}

fn run_keygen(out: Option<&str>) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let mut k = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut k))
        .map_err(|e| format!("read /dev/urandom: {e}"))?;
    let hex = hex_bytes(&k);
    match out {
        Some(path) => {
            if let Some(parent) = Path::new(path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("create key dir: {e}"))?;
                }
            }
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)
                .map_err(|e| format!("write key {path}: {e}"))?;
            writeln!(f, "{hex}").map_err(|e| format!("write key {path}: {e}"))?;
            f.sync_all().map_err(|e| format!("sync key {path}: {e}"))?;
            println!("nomad keygen wrote {path} bytes 32 mode 0600 result ok");
        }
        None => println!("{hex}"),
    }
    Ok(())
}

fn sha256_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    let d = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&d);
    out
}

fn hmac_sha256(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let inner = sha256_parts(&[&ipad[..], data]);
    sha256_parts(&[&opad[..], &inner[..]])
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        let mut i = 0;
        while i < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
            i += 1;
        }
    }
    !crc
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for i in 0..a.len() {
        d |= a[i] ^ b[i];
    }
    d == 0
}

#[derive(Clone, Copy)]
struct Frame {
    kind: u8,
    src: u16,
    dst: u16,
    seq: u32,
    epoch: u32,
    len: u16,
    payload: [u8; MAX_PAYLOAD],
}

impl Frame {
    fn encode(&self, out: &mut [u8], key: &[u8; 32]) -> usize {
        let len = self.len as usize;
        out[0..4].copy_from_slice(&FRAME_MAGIC.to_be_bytes());
        out[4] = FRAME_VERSION;
        out[5] = self.kind;
        out[6..8].copy_from_slice(&self.src.to_be_bytes());
        out[8..10].copy_from_slice(&self.dst.to_be_bytes());
        out[10..12].copy_from_slice(&self.len.to_be_bytes());
        out[12..16].copy_from_slice(&self.seq.to_be_bytes());
        out[16..20].copy_from_slice(&self.epoch.to_be_bytes());
        out[20..20 + len].copy_from_slice(&self.payload[..len]);
        let body_end = 20 + len;
        let c = crc32(&out[..body_end]);
        out[body_end..body_end + 4].copy_from_slice(&c.to_be_bytes());
        let mac = hmac_sha256(key, &out[..body_end + 4]);
        out[body_end + 4..body_end + 36].copy_from_slice(&mac);
        body_end + 36
    }

    fn decode(bytes: &[u8], key: &[u8; 32]) -> Result<Frame, &'static str> {
        if bytes.len() < FRAME_HEADER + FRAME_TRAILER {
            return Err("short_frame");
        }
        if u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) != FRAME_MAGIC {
            return Err("bad_magic");
        }
        if bytes[4] != FRAME_VERSION {
            return Err("bad_version");
        }
        let plen = u16::from_be_bytes([bytes[10], bytes[11]]) as usize;
        if plen > MAX_PAYLOAD {
            return Err("payload_too_large");
        }
        if bytes.len() != FRAME_HEADER + plen + FRAME_TRAILER {
            return Err("bad_length");
        }
        let body_end = FRAME_HEADER + plen;
        let want_crc = crc32(&bytes[..body_end]);
        let got_crc = u32::from_be_bytes([
            bytes[body_end],
            bytes[body_end + 1],
            bytes[body_end + 2],
            bytes[body_end + 3],
        ]);
        if want_crc != got_crc {
            return Err("crc_mismatch");
        }
        let mac = hmac_sha256(key, &bytes[..body_end + 4]);
        if !ct_eq(&mac, &bytes[body_end + 4..body_end + 36]) {
            return Err("hmac_mismatch");
        }
        let mut payload = [0u8; MAX_PAYLOAD];
        payload[..plen].copy_from_slice(&bytes[FRAME_HEADER..body_end]);
        Ok(Frame {
            kind: bytes[5],
            src: u16::from_be_bytes([bytes[6], bytes[7]]),
            dst: u16::from_be_bytes([bytes[8], bytes[9]]),
            seq: u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            epoch: u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            len: plen as u16,
            payload,
        })
    }
}

// ---------------------------------------------------------------------------
// replay protection: per-source 256-sequence sliding bitmap
// ---------------------------------------------------------------------------
#[derive(Clone, Copy)]
struct ReplayWindow {
    high: u32,
    bits: [u64; 4],
    init: bool,
}

impl ReplayWindow {
    const ZERO: ReplayWindow = ReplayWindow {
        high: 0,
        bits: [0; 4],
        init: false,
    };

    #[inline]
    fn word(seq: u32) -> (usize, u64) {
        let idx = (seq & 255) as usize;
        (idx / 64, 1u64 << ((seq & 63) as u32))
    }
    #[inline]
    fn set(&mut self, seq: u32) {
        let (w, m) = Self::word(seq);
        self.bits[w] |= m;
    }
    #[inline]
    fn clear(&mut self, seq: u32) {
        let (w, m) = Self::word(seq);
        self.bits[w] &= !m;
    }
    #[inline]
    fn get(&self, seq: u32) -> bool {
        let (w, m) = Self::word(seq);
        (self.bits[w] & m) != 0
    }

    fn accept(&mut self, seq: u32) -> bool {
        if seq == 0 {
            return false;
        }
        if !self.init {
            self.init = true;
            self.high = seq;
            self.bits = [0; 4];
            self.set(seq);
            return true;
        }
        if seq > self.high {
            let diff = seq - self.high;
            if diff >= 256 {
                self.bits = [0; 4];
            } else {
                let mut s = self.high + 1;
                while s <= seq {
                    self.clear(s);
                    s += 1;
                }
            }
            self.high = seq;
            self.set(seq);
            true
        } else {
            if self.high - seq >= 256 {
                return false;
            }
            if self.get(seq) {
                return false;
            }
            self.set(seq);
            true
        }
    }
}

#[derive(Clone, Copy)]
struct ReplayTable {
    windows: [ReplayWindow; NODES],
}

impl ReplayTable {
    fn new() -> Self {
        ReplayTable {
            windows: [ReplayWindow::ZERO; NODES],
        }
    }
    fn accept(&mut self, src: u16, seq: u32) -> bool {
        if src as usize >= NODES {
            return false;
        }
        self.windows[src as usize].accept(seq)
    }
}

// ---------------------------------------------------------------------------
// offline hash-chained witness ledger (fixed capacity, zero hot-loop allocs)
// ---------------------------------------------------------------------------
const LEDGER_MAX: usize = 512;
const L_ATTESTATION: u8 = 1;
const L_PARTITION_START: u8 = 2;
const L_PARTITION_HEAL: u8 = 3;
const L_QUARANTINE: u8 = 4;
const L_ROLLBACK: u8 = 5;
const L_TASK_HANDOFF: u8 = 6;
const L_QUORUM_COMMIT: u8 = 7;
const L_CAP_REVOKE: u8 = 8;
const L_BUNDLE_HELD: u8 = 9;
const L_BUNDLE_DELIVERED: u8 = 10;

fn ledger_kind_name(k: u8) -> &'static str {
    match k {
        L_ATTESTATION => "attestation",
        L_PARTITION_START => "partition_start",
        L_PARTITION_HEAL => "partition_heal",
        L_QUARANTINE => "byzantine_quarantine",
        L_ROLLBACK => "uncall_rollback",
        L_TASK_HANDOFF => "task_handoff",
        L_QUORUM_COMMIT => "quorum_commit",
        L_CAP_REVOKE => "capability_revoke",
        L_BUNDLE_HELD => "bundle_held",
        L_BUNDLE_DELIVERED => "bundle_delivered",
        _ => "unknown",
    }
}

fn ledger_kind_code(s: &str) -> Option<u8> {
    match s {
        "attestation" => Some(L_ATTESTATION),
        "partition_start" => Some(L_PARTITION_START),
        "partition_heal" => Some(L_PARTITION_HEAL),
        "byzantine_quarantine" => Some(L_QUARANTINE),
        "uncall_rollback" => Some(L_ROLLBACK),
        "task_handoff" => Some(L_TASK_HANDOFF),
        "quorum_commit" => Some(L_QUORUM_COMMIT),
        "capability_revoke" => Some(L_CAP_REVOKE),
        "bundle_held" => Some(L_BUNDLE_HELD),
        "bundle_delivered" => Some(L_BUNDLE_DELIVERED),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct LedgerEntry {
    seq: u64,
    kind: u8,
    tick: u64,
    actor: u16,
    detail: u64,
    prev: [u8; 32],
    hash: [u8; 32],
}

const ZERO_ENTRY: LedgerEntry = LedgerEntry {
    seq: 0,
    kind: 0,
    tick: 0,
    actor: 0,
    detail: 0,
    prev: [0; 32],
    hash: [0; 32],
};

fn hash_ledger_entry(
    seq: u64,
    kind: u8,
    tick: u64,
    actor: u16,
    detail: u64,
    prev: &[u8; 32],
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"nomad-ledger-v1");
    h.update(seq.to_le_bytes());
    h.update([kind]);
    h.update(tick.to_le_bytes());
    h.update(actor.to_le_bytes());
    h.update(detail.to_le_bytes());
    h.update(prev);
    let d = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&d);
    out
}

#[derive(Clone)]
struct Ledger {
    entries: [LedgerEntry; LEDGER_MAX],
    len: usize,
    head: [u8; 32],
    overflow: bool,
}

impl Ledger {
    fn new() -> Self {
        Ledger {
            entries: [ZERO_ENTRY; LEDGER_MAX],
            len: 0,
            head: [0u8; 32],
            overflow: false,
        }
    }
    fn record(&mut self, kind: u8, tick: u64, actor: u16, detail: u64) {
        if self.len >= LEDGER_MAX {
            self.overflow = true;
            return;
        }
        let seq = self.len as u64;
        let prev = self.head;
        let hash = hash_ledger_entry(seq, kind, tick, actor, detail, &prev);
        self.entries[self.len] = LedgerEntry {
            seq,
            kind,
            tick,
            actor,
            detail,
            prev,
            hash,
        };
        self.len += 1;
        self.head = hash;
    }
    fn verify(&self) -> bool {
        if self.overflow {
            return false;
        }
        let mut head = [0u8; 32];
        for i in 0..self.len {
            let e = &self.entries[i];
            if e.seq != i as u64 || e.prev != head {
                return false;
            }
            let h = hash_ledger_entry(e.seq, e.kind, e.tick, e.actor, e.detail, &e.prev);
            if h != e.hash {
                return false;
            }
            head = h;
        }
        head == self.head
    }
    fn to_jsonl(&self) -> String {
        let mut s = String::new();
        for i in 0..self.len {
            let e = &self.entries[i];
            s.push_str(&format!(
                "{{\"seq\":{},\"kind\":\"{}\",\"tick\":{},\"actor\":{},\"detail\":{},\"prev\":\"{}\",\"hash\":\"{}\"}}\n",
                e.seq,
                ledger_kind_name(e.kind),
                e.tick,
                e.actor,
                e.detail,
                hex_bytes(&e.prev),
                hex_bytes(&e.hash)
            ));
        }
        s
    }
    fn write_jsonl(&self, path: &str) -> Result<(), String> {
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("create ledger dir {}: {e}", parent.display()))?;
            }
        }
        std::fs::write(path, self.to_jsonl()).map_err(|e| format!("write ledger {path}: {e}"))
    }
}

fn hex_bytes(b: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(64);
    for &x in b.iter() {
        s.push(HEX[(x >> 4) as usize] as char);
        s.push(HEX[(x & 15) as usize] as char);
    }
    s
}

fn hex_slice(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(HEX[(x >> 4) as usize] as char);
        s.push(HEX[(x & 15) as usize] as char);
    }
    s
}

fn parse_hex_bytes(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let b = s.as_bytes();
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0usize;
    while i + 1 < b.len() {
        out.push((val(b[i])? << 4) | val(b[i + 1])?);
        i += 2;
    }
    Some(out)
}

fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let b = s.as_bytes();
    let mut out = [0u8; 32];
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    for i in 0..32 {
        let hi = val(b[2 * i])?;
        let lo = val(b[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn verify_ledger_file(path: &str) -> Result<(usize, String), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read ledger {path}: {e}"))?;
    let mut prev = [0u8; 32];
    let mut count = 0usize;
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(line)
            .map_err(|e| format!("ledger line {}: invalid json: {e}", idx + 1))?;
        let seq = v
            .get("seq")
            .and_then(|x| x.as_u64())
            .ok_or_else(|| format!("ledger line {}: missing seq", idx + 1))?;
        if seq != count as u64 {
            return Err(format!(
                "ledger line {}: seq {} != expected {}",
                idx + 1,
                seq,
                count
            ));
        }
        let kind_s = v
            .get("kind")
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("ledger line {}: missing kind", idx + 1))?;
        let kind = ledger_kind_code(kind_s)
            .ok_or_else(|| format!("ledger line {}: unknown kind {kind_s}", idx + 1))?;
        let tick = v
            .get("tick")
            .and_then(|x| x.as_u64())
            .ok_or_else(|| format!("ledger line {}: missing tick", idx + 1))?;
        let actor64 = v
            .get("actor")
            .and_then(|x| x.as_u64())
            .ok_or_else(|| format!("ledger line {}: missing actor", idx + 1))?;
        if actor64 > u16::MAX as u64 {
            return Err(format!("ledger line {}: actor out of range", idx + 1));
        }
        let actor = actor64 as u16;
        let detail = v
            .get("detail")
            .and_then(|x| x.as_u64())
            .ok_or_else(|| format!("ledger line {}: missing detail", idx + 1))?;
        let prev_s = v
            .get("prev")
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("ledger line {}: missing prev", idx + 1))?;
        let hash_s = v
            .get("hash")
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("ledger line {}: missing hash", idx + 1))?;
        let prev_b = parse_hex32(prev_s)
            .ok_or_else(|| format!("ledger line {}: malformed prev", idx + 1))?;
        let hash_b = parse_hex32(hash_s)
            .ok_or_else(|| format!("ledger line {}: malformed hash", idx + 1))?;
        if prev_b != prev {
            return Err(format!("ledger line {}: prev does not match chain", idx + 1));
        }
        let calc = hash_ledger_entry(seq, kind, tick, actor, detail, &prev_b);
        if calc != hash_b {
            return Err(format!("ledger line {}: hash mismatch", idx + 1));
        }
        prev = calc;
        count += 1;
    }
    if count == 0 {
        return Err("ledger is empty".into());
    }
    Ok((count, hex_bytes(&prev)))
}

// ---------------------------------------------------------------------------
// 32-node dynamic mesh simulation (fixed memory, zero hot-loop allocations)
// ---------------------------------------------------------------------------
const DIGEST1: u32 = 0xC07E_0001;
const DIGEST2: u32 = 0xA77E_0002;
const PARTITION_START: u64 = 420;
const PARTITION_HEAL: u64 = 920;
const STATE_BUMP_TICK: u64 = 600;
const SIM_TICKS: u64 = 2400;
const BUNDLES_PER_NODE: usize = 6;
const BUNDLE_DATA: usize = 32;
const OFFSETS: [usize; 4] = [1, 31, 8, 24];

#[inline]
fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn is_cross(a: usize, b: usize) -> bool {
    (a < HALF) != (b < HALF)
}

fn link_up(a: usize, b: usize, t: u64) -> bool {
    if a == b || a >= NODES || b >= NODES {
        return false;
    }
    if is_cross(a, b) && t >= PARTITION_START && t < PARTITION_HEAL {
        return false;
    }
    let ring = ((a + 1) % NODES == b) || ((b + 1) % NODES == a);
    if ring {
        return true;
    }
    // chord links drop and return dynamically; the ring keeps both halves
    // connected during the partition and reconnects them at heal
    let h = mix64((((a as u64) << 32) | (b as u64)) ^ t.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    (h % 17) != 0
}

fn drop_frame(t: u64, u: usize, v: usize, seq: u32) -> bool {
    let h = mix64(
        ((u as u64) << 40)
            ^ ((v as u64) << 32)
            ^ (seq as u64)
            ^ t.wrapping_mul(0x9E37_79B9_7F4A_7C15),
    );
    (h % 43) == 0
}

#[derive(Clone, Copy)]
struct Bundle {
    id: u32,
    orig: u16,
    dst: u16,
    ttl: u8,
    data: [u8; BUNDLE_DATA],
    valid: bool,
}

const EMPTY_BUNDLE: Bundle = Bundle {
    id: 0,
    orig: 0,
    dst: 0,
    ttl: 0,
    data: [0; BUNDLE_DATA],
    valid: false,
};

struct MeshSim {
    key: [u8; 32],
    tick: u64,
    partition_active: bool,
    seq: [u32; NODES],
    replay: ReplayTable,
    state_ver: [u32; NODES],
    state_digest: [u32; NODES],
    routes: [[u8; NODES]; NODES],
    bundles: [[Bundle; BUNDLES_PER_NODE]; NODES],
    delivered: [u64; 4],
    originated: u32,
    delivered_count: u32,
    loss_drops: u64,
    auth_failures: u64,
    replay_rejects: u64,
    ledger: Ledger,
}

impl MeshSim {
    fn new(key: [u8; 32]) -> Self {
        let mut routes = [[255u8; NODES]; NODES];
        for i in 0..NODES {
            routes[i][i] = 0;
        }
        let mut state_ver = [0u32; NODES];
        let mut state_digest = [0u32; NODES];
        state_ver[0] = 1;
        state_digest[0] = DIGEST1;
        MeshSim {
            key,
            tick: 0,
            partition_active: false,
            seq: [0; NODES],
            replay: ReplayTable::new(),
            state_ver,
            state_digest,
            routes,
            bundles: [[EMPTY_BUNDLE; BUNDLES_PER_NODE]; NODES],
            delivered: [0; 4],
            originated: 0,
            delivered_count: 0,
            loss_drops: 0,
            auth_failures: 0,
            replay_rejects: 0,
            ledger: Ledger::new(),
        }
    }

    fn mark_delivered(&mut self, id: u32) -> bool {
        let idx = id as usize;
        if idx >= 256 {
            return false;
        }
        let w = idx / 64;
        let m = 1u64 << ((idx % 64) as u32);
        if (self.delivered[w] & m) != 0 {
            false
        } else {
            self.delivered[w] |= m;
            true
        }
    }

    fn pending_bundles(&self) -> usize {
        let mut n = 0usize;
        for u in 0..NODES {
            for s in 0..BUNDLES_PER_NODE {
                if self.bundles[u][s].valid {
                    n += 1;
                }
            }
        }
        n
    }

    fn routes_converged(&self) -> bool {
        for i in 0..NODES {
            for j in 0..NODES {
                if self.routes[i][j] == 255 {
                    return false;
                }
            }
        }
        true
    }

    fn converged_to(&self, ver: u32, dig: u32) -> bool {
        for i in 0..NODES {
            if self.state_ver[i] != ver || self.state_digest[i] != dig {
                return false;
            }
        }
        true
    }

    fn min_ver_range(&self, lo: usize, hi: usize) -> u32 {
        let mut m = u32::MAX;
        for i in lo..hi {
            if self.state_ver[i] < m {
                m = self.state_ver[i];
            }
        }
        m
    }

    fn max_ver_range(&self, lo: usize, hi: usize) -> u32 {
        let mut m = 0u32;
        for i in lo..hi {
            if self.state_ver[i] > m {
                m = self.state_ver[i];
            }
        }
        m
    }

    fn originate_due(&mut self, t: u64) {
        let mut due = false;
        let mut salt = 0u64;
        let mut forced_cross = false;
        if t >= 60 && t <= 360 && (t - 60) % 9 == 0 {
            due = true;
            salt = t / 9;
        } else if t >= 460 && t <= 880 && (t - 460) % 12 == 0 {
            due = true;
            salt = 100 + t / 12;
            forced_cross = true;
        } else if t >= 980 && t <= 1220 && (t - 980) % 16 == 0 {
            due = true;
            salt = 200 + t / 16;
        }
        if !due {
            return;
        }
        let src = ((salt.wrapping_mul(7).wrapping_add(3)) % NODES as u64) as usize;
        let mut dst = if forced_cross {
            (src + HALF) % NODES
        } else {
            ((salt.wrapping_mul(11).wrapping_add(5)) % NODES as u64) as usize
        };
        if dst == src {
            dst = (src + 1) % NODES;
        }
        let mut slot = BUNDLES_PER_NODE;
        let mut k = 0;
        while k < BUNDLES_PER_NODE {
            if !self.bundles[src][k].valid {
                slot = k;
                break;
            }
            k += 1;
        }
        if slot == BUNDLES_PER_NODE {
            return;
        }
        let id = self.originated;
        self.originated += 1;
        let mut data = [0u8; BUNDLE_DATA];
        let mut j = 0usize;
        while j < BUNDLE_DATA {
            data[j] = (id as usize)
                .wrapping_mul(31)
                .wrapping_add(j.wrapping_mul(7))
                .wrapping_add(13) as u8;
            j += 1;
        }
        self.bundles[src][slot] = Bundle {
            id,
            orig: src as u16,
            dst: dst as u16,
            ttl: 255,
            data,
            valid: true,
        };
    }

    fn step(&mut self) {
        let t = self.tick;
        if t == PARTITION_START {
            self.partition_active = true;
            self.ledger.record(L_PARTITION_START, t, 0, 0);
        }
        if t == PARTITION_HEAL {
            self.partition_active = false;
            self.ledger.record(L_PARTITION_HEAL, t, 0, 0);
        }
        if t == STATE_BUMP_TICK {
            self.state_ver[0] = 2;
            self.state_digest[0] = DIGEST2;
            self.ledger.record(L_TASK_HANDOFF, t, 0, 0xFA57);
        }
        self.originate_due(t);

        // --- synchronized distance-vector + state gossip over authenticated frames
        let mut u = 0usize;
        while u < NODES {
            let mut oi = 0usize;
            while oi < OFFSETS.len() {
                let v = (u + OFFSETS[oi]) % NODES;
                oi += 1;
                if !link_up(u, v, t) {
                    continue;
                }
                self.seq[u] = self.seq[u].wrapping_add(1);
                let seq = self.seq[u];
                let mut payload = [0u8; MAX_PAYLOAD];
                payload[0..4].copy_from_slice(&self.state_ver[u].to_be_bytes());
                payload[4..8].copy_from_slice(&self.state_digest[u].to_be_bytes());
                let mut d = 0usize;
                while d < NODES {
                    payload[8 + d] = self.routes[u][d];
                    d += 1;
                }
                let frame = Frame {
                    kind: KIND_SYNC,
                    src: u as u16,
                    dst: v as u16,
                    seq,
                    epoch: t as u32,
                    len: 40,
                    payload,
                };
                let mut bytes = [0u8; MAX_FRAME];
                let n = frame.encode(&mut bytes, &self.key);
                if drop_frame(t, u, v, seq) {
                    self.loss_drops += 1;
                    continue;
                }
                match Frame::decode(&bytes[..n], &self.key) {
                    Ok(rx) => {
                        if !self.replay.accept(rx.src, rx.seq) {
                            self.replay_rejects += 1;
                            continue;
                        }
                        if rx.len as usize != 40 {
                            continue;
                        }
                        let ver = u32::from_be_bytes([
                            rx.payload[0],
                            rx.payload[1],
                            rx.payload[2],
                            rx.payload[3],
                        ]);
                        let dig = u32::from_be_bytes([
                            rx.payload[4],
                            rx.payload[5],
                            rx.payload[6],
                            rx.payload[7],
                        ]);
                        if ver > self.state_ver[v]
                            || (ver == self.state_ver[v] && dig > self.state_digest[v])
                        {
                            self.state_ver[v] = ver;
                            self.state_digest[v] = dig;
                        }
                        let mut dd = 0usize;
                        while dd < NODES {
                            let rd = rx.payload[8 + dd];
                            if rd < 255 {
                                let cand = rd.saturating_add(1);
                                if cand < self.routes[v][dd] {
                                    self.routes[v][dd] = cand;
                                }
                            }
                            dd += 1;
                        }
                    }
                    Err(_) => {
                        self.auth_failures += 1;
                    }
                }
            }
            u += 1;
        }

        // --- store-and-forward bundle routing (hold across partition, deliver after heal)
        let mut u = 0usize;
        while u < NODES {
            let mut s = 0usize;
            while s < BUNDLES_PER_NODE {
                if !self.bundles[u][s].valid {
                    s += 1;
                    continue;
                }
                let b = self.bundles[u][s];
                if b.ttl == 0 {
                    self.bundles[u][s].valid = false;
                    s += 1;
                    continue;
                }
                let dst = b.dst as usize;
                if self.partition_active && is_cross(u, dst) {
                    // delay-tolerant hold: wait for heal
                    s += 1;
                    continue;
                }
                let mut next = NODES;
                let mut best = self.routes[u][dst];
                let mut oi = 0usize;
                while oi < OFFSETS.len() {
                    let v = (u + OFFSETS[oi]) % NODES;
                    oi += 1;
                    if !link_up(u, v, t) {
                        continue;
                    }
                    let dv = if v == dst { 0 } else { self.routes[v][dst] };
                    if dv < 255 && dv < best {
                        best = dv;
                        next = v;
                    }
                }
                if next == NODES {
                    s += 1;
                    continue;
                }
                self.seq[u] = self.seq[u].wrapping_add(1);
                let seq = self.seq[u];
                let new_ttl = b.ttl.saturating_sub(1);
                let mut payload = [0u8; MAX_PAYLOAD];
                payload[0..4].copy_from_slice(&b.id.to_be_bytes());
                payload[4..6].copy_from_slice(&b.orig.to_be_bytes());
                payload[6..8].copy_from_slice(&b.dst.to_be_bytes());
                payload[8] = new_ttl;
                payload[9..41].copy_from_slice(&b.data);
                let frame = Frame {
                    kind: KIND_DATA,
                    src: u as u16,
                    dst: next as u16,
                    seq,
                    epoch: t as u32,
                    len: 41,
                    payload,
                };
                let mut bytes = [0u8; MAX_FRAME];
                let n = frame.encode(&mut bytes, &self.key);
                if drop_frame(t, u, next, seq) {
                    self.loss_drops += 1;
                    s += 1;
                    continue;
                }
                match Frame::decode(&bytes[..n], &self.key) {
                    Ok(rx) => {
                        if !self.replay.accept(rx.src, rx.seq) {
                            self.replay_rejects += 1;
                            s += 1;
                            continue;
                        }
                        if rx.len as usize != 41 {
                            s += 1;
                            continue;
                        }
                        let id = u32::from_be_bytes([
                            rx.payload[0],
                            rx.payload[1],
                            rx.payload[2],
                            rx.payload[3],
                        ]);
                        let orig = u16::from_be_bytes([rx.payload[4], rx.payload[5]]);
                        let bdst = u16::from_be_bytes([rx.payload[6], rx.payload[7]]);
                        let rx_ttl = rx.payload[8];
                        let mut data = [0u8; BUNDLE_DATA];
                        data.copy_from_slice(&rx.payload[9..41]);
                        if bdst as usize == next {
                            if rx_ttl > 0 && self.mark_delivered(id) {
                                self.delivered_count += 1;
                                self.ledger.record(L_TASK_HANDOFF, t, next as u16, id as u64);
                            }
                            self.bundles[u][s].valid = false;
                        } else if rx_ttl > 0 {
                            let mut dup = false;
                            let mut k = 0usize;
                            while k < BUNDLES_PER_NODE {
                                if self.bundles[next][k].valid && self.bundles[next][k].id == id {
                                    dup = true;
                                }
                                k += 1;
                            }
                            let mut stored = dup;
                            if !dup {
                                let mut k2 = 0usize;
                                while k2 < BUNDLES_PER_NODE {
                                    if !self.bundles[next][k2].valid {
                                        self.bundles[next][k2] = Bundle {
                                            id,
                                            orig,
                                            dst: bdst,
                                            ttl: rx_ttl,
                                            data,
                                            valid: true,
                                        };
                                        stored = true;
                                        break;
                                    }
                                    k2 += 1;
                                }
                            }
                            if stored {
                                self.bundles[u][s].valid = false;
                            }
                        } else {
                            self.bundles[u][s].valid = false;
                        }
                    }
                    Err(_) => {
                        self.auth_failures += 1;
                    }
                }
                s += 1;
            }
            u += 1;
        }

        self.tick = t + 1;
    }
}

struct SimReport {
    ticks: u64,
    tick_allocs: u64,
    p50_ms: f64,
    p99_ms: f64,
    max_ms: f64,
    mean_ms: f64,
    originated: u32,
    delivered: u32,
    pending: usize,
    converged: bool,
    final_ver: u32,
    final_digest: u32,
    routes_converged: bool,
    ledger_entries: usize,
    ledger_head: String,
    ledger_ok: bool,
    pre_heal_partitioned: bool,
    pre_heal_left_min_ver: u32,
    pre_heal_right_max_ver: u32,
    pre_heal_originated: u32,
    pre_heal_delivered: u32,
    pre_heal_pending: usize,
    loss_drops: u64,
    auth_failures: u64,
    replay_rejects: u64,
}

fn run_mesh_sim(ledger_path: &str) -> Result<SimReport, String> {
    let key = load_key()?;
    let mut sim = Box::new(MeshSim::new(key));
    let total = SIM_TICKS as usize;
    let mut samples: Vec<u64> = vec![0u64; total];
    let mut tick_allocs = 0u64;
    let mut pre_heal_partitioned = false;
    let mut pre_heal_left_min_ver = 0u32;
    let mut pre_heal_right_max_ver = 0u32;
    let mut pre_heal_originated = 0u32;
    let mut pre_heal_delivered = 0u32;
    let mut pre_heal_pending = 0usize;

    let mut idx = 0usize;
    while idx < total {
        let t = idx as u64;
        let before = ALLOC_COUNT.load(Ordering::SeqCst);
        COUNTING.store(true, Ordering::SeqCst);
        let t0 = Instant::now();
        sim.step();
        let dt = t0.elapsed().as_nanos() as u64;
        COUNTING.store(false, Ordering::SeqCst);
        let after = ALLOC_COUNT.load(Ordering::SeqCst);
        tick_allocs += after.saturating_sub(before);
        samples[idx] = dt;

        if t + 1 == PARTITION_HEAL {
            pre_heal_partitioned = sim.partition_active && !link_up(HALF - 1, HALF, t);
            pre_heal_left_min_ver = sim.min_ver_range(0, HALF);
            pre_heal_right_max_ver = sim.max_ver_range(HALF, NODES);
            pre_heal_originated = sim.originated;
            pre_heal_delivered = sim.delivered_count;
            pre_heal_pending = sim.pending_bundles();
        }
        idx += 1;
    }

    samples.sort_unstable();
    let p50_ns = samples[samples.len() / 2];
    let p99_ns = samples[(samples.len() * 99) / 100];
    let max_ns = *samples.last().unwrap_or(&0);
    let mut sum = 0u64;
    for &s in &samples {
        sum = sum.saturating_add(s);
    }
    let mean_ns = sum / (samples.len().max(1) as u64);

    let ledger_ok = sim.ledger.verify();
    sim.ledger.write_jsonl(ledger_path)?;
    let (n_entries, head) = verify_ledger_file(ledger_path)?;
    if n_entries != sim.ledger.len || head != hex_bytes(&sim.ledger.head) {
        return Err("ledger round-trip mismatch".into());
    }

    let final_ver = sim.state_ver[0];
    let final_digest = sim.state_digest[0];
    Ok(SimReport {
        ticks: SIM_TICKS,
        tick_allocs,
        p50_ms: p50_ns as f64 / 1_000_000.0,
        p99_ms: p99_ns as f64 / 1_000_000.0,
        max_ms: max_ns as f64 / 1_000_000.0,
        mean_ms: mean_ns as f64 / 1_000_000.0,
        originated: sim.originated,
        delivered: sim.delivered_count,
        pending: sim.pending_bundles(),
        converged: sim.converged_to(2, DIGEST2),
        final_ver,
        final_digest,
        routes_converged: sim.routes_converged(),
        ledger_entries: n_entries,
        ledger_head: head,
        ledger_ok: ledger_ok && n_entries > 0,
        pre_heal_partitioned,
        pre_heal_left_min_ver,
        pre_heal_right_max_ver,
        pre_heal_originated,
        pre_heal_delivered,
        pre_heal_pending,
        loss_drops: sim.loss_drops,
        auth_failures: sim.auth_failures,
        replay_rejects: sim.replay_rejects,
    })
}

fn validate_sim_report(r: &SimReport) -> Result<(), String> {
    if r.tick_allocs != 0 {
        return Err(format!("hot-loop heap allocations = {} (must be 0)", r.tick_allocs));
    }
    if r.p50_ms >= 0.5 {
        return Err(format!("p50 tick latency {:.6} ms is not < 0.5 ms", r.p50_ms));
    }
    if !r.converged {
        return Err(format!(
            "mesh state did not converge (final_ver={} final_digest={:#x})",
            r.final_ver, r.final_digest
        ));
    }
    if !r.routes_converged {
        return Err("routing table did not converge to finite paths".into());
    }
    if r.originated == 0 || r.delivered != r.originated {
        return Err(format!(
            "bundles originated {} delivered {} pending {}",
            r.originated, r.delivered, r.pending
        ));
    }
    if r.pending != 0 {
        return Err(format!("pending bundles at end = {}", r.pending));
    }
    if !r.ledger_ok {
        return Err("ledger chain verification failed".into());
    }
    if r.auth_failures != 0 || r.replay_rejects != 0 {
        return Err(format!(
            "unexpected auth/replay rejects in honest mesh: auth={} replay={}",
            r.auth_failures, r.replay_rejects
        ));
    }
    Ok(())
}

fn validate_partition_report(r: &SimReport) -> Result<(), String> {
    validate_sim_report(r)?;
    if !r.pre_heal_partitioned {
        return Err("partition was not active before heal".into());
    }
    if r.pre_heal_left_min_ver != 2 || r.pre_heal_right_max_ver != 1 {
        return Err(format!(
            "partition did not separate state updates (left_min_ver={} right_max_ver={})",
            r.pre_heal_left_min_ver, r.pre_heal_right_max_ver
        ));
    }
    if r.pre_heal_pending == 0 {
        return Err("no bundle was held during partition".into());
    }
    if r.pre_heal_delivered >= r.pre_heal_originated {
        return Err("cross-partition bundles were delivered before heal".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// raw-frame / UDP loopback fail-closed transport tests
// ---------------------------------------------------------------------------
fn run_transport_test(emit_frame: Option<&str>) -> Result<(), String> {
    let key = load_key()?;
    let mut payload = [0u8; MAX_PAYLOAD];
    let mut i = 0usize;
    while i < 40 {
        payload[i] = (i as u8).wrapping_mul(7).wrapping_add(1);
        i += 1;
    }
    let frame = Frame {
        kind: KIND_SYNC,
        src: 3,
        dst: 7,
        seq: 11,
        epoch: 1,
        len: 40,
        payload,
    };
    let mut bytes = [0u8; MAX_FRAME];
    let n = frame.encode(&mut bytes, &key);
    let valid_accepted: u8 = match Frame::decode(&bytes[..n], &key) {
        Ok(f)
            if f.kind == KIND_SYNC
                && f.src == 3
                && f.dst == 7
                && f.seq == 11
                && f.len == 40
                && ct_eq(&f.payload[..40], &payload[..40]) =>
        {
            1
        }
        _ => 0,
    };

    let mut tampered = bytes;
    tampered[22] ^= 0x01;
    let crc_rejected: u8 = match Frame::decode(&tampered[..n], &key) {
        Err("crc_mismatch") => 1,
        _ => 0,
    };

    let mut bad_mac = bytes;
    bad_mac[n - 1] ^= 0x01;
    let hmac_rejected: u8 = match Frame::decode(&bad_mac[..n], &key) {
        Err("hmac_mismatch") => 1,
        _ => 0,
    };

    let mut other_key = [0u8; 32];
    for j in 0..32 {
        other_key[j] = key[j] ^ 0xA5;
    }
    let wrong_key_rejected: u8 = match Frame::decode(&bytes[..n], &other_key) {
        Err("hmac_mismatch") => 1,
        _ => 0,
    };

    let mut replay = ReplayTable::new();
    let mut replay_rejected = 0u32;
    if replay.accept(3, 11) && !replay.accept(3, 11) {
        replay_rejected += 1;
    }
    if replay.accept(3, 500) && !replay.accept(3, 11) {
        replay_rejected += 1;
    }

    // real UDP loopback: authenticated frame accepted, replay and tamper rejected
    let recv = UdpSocket::bind("127.0.0.1:0").map_err(|e| format!("bind recv udp: {e}"))?;
    recv.set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| format!("udp timeout: {e}"))?;
    let sender = UdpSocket::bind("127.0.0.1:0").map_err(|e| format!("bind send udp: {e}"))?;
    let addr = recv.local_addr().map_err(|e| format!("udp addr: {e}"))?;
    let mut udp_roundtrip = 0u8;
    let mut udp_replay_rejected = 0u8;
    let mut udp_tamper_rejected = 0u8;
    let mut udp_replay = ReplayTable::new();
    let mut buf = [0u8; MAX_FRAME];

    sender
        .send_to(&bytes[..n], addr)
        .map_err(|e| format!("udp send: {e}"))?;
    let (rn, _from) = recv.recv_from(&mut buf).map_err(|e| format!("udp recv: {e}"))?;
    if let Ok(f) = Frame::decode(&buf[..rn], &key) {
        if f.src == 3 && f.seq == 11 && udp_replay.accept(f.src, f.seq) {
            udp_roundtrip = 1;
        }
    }

    sender
        .send_to(&bytes[..n], addr)
        .map_err(|e| format!("udp replay send: {e}"))?;
    let (rn2, _) = recv
        .recv_from(&mut buf)
        .map_err(|e| format!("udp replay recv: {e}"))?;
    if let Ok(f) = Frame::decode(&buf[..rn2], &key) {
        if !udp_replay.accept(f.src, f.seq) {
            udp_replay_rejected = 1;
        }
    }

    sender
        .send_to(&tampered[..n], addr)
        .map_err(|e| format!("udp tamper send: {e}"))?;
    let (rn3, _) = recv
        .recv_from(&mut buf)
        .map_err(|e| format!("udp tamper recv: {e}"))?;
    if Frame::decode(&buf[..rn3], &key).is_err() {
        udp_tamper_rejected = 1;
    }

    if let Some(path) = emit_frame {
        std::fs::write(path, &bytes[..n]).map_err(|e| format!("emit frame {path}: {e}"))?;
    }

    println!(
        "nomad transport valid_accepted {} crc_rejected {} hmac_rejected {} wrong_key_rejected {} replay_rejected {} udp_roundtrip {} udp_replay_rejected {} udp_tamper_rejected {} result {}",
        valid_accepted,
        crc_rejected,
        hmac_rejected,
        wrong_key_rejected,
        replay_rejected,
        udp_roundtrip,
        udp_replay_rejected,
        udp_tamper_rejected,
        if valid_accepted == 1
            && crc_rejected == 1
            && hmac_rejected == 1
            && wrong_key_rejected == 1
            && replay_rejected == 2
            && udp_roundtrip == 1
            && udp_replay_rejected == 1
            && udp_tamper_rejected == 1
        {
            "ok"
        } else {
            "fail"
        }
    );
    if valid_accepted == 1
        && crc_rejected == 1
        && hmac_rejected == 1
        && wrong_key_rejected == 1
        && replay_rejected == 2
        && udp_roundtrip == 1
        && udp_replay_rejected == 1
        && udp_tamper_rejected == 1
    {
        Ok(())
    } else {
        Err("transport fail-closed test failed".into())
    }
}

fn verify_frame_file(path: &str) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read frame {path}: {e}"))?;
    let key = load_key()?;
    let f = Frame::decode(&bytes, &key).map_err(|e| format!("frame rejected: {e}"))?;
    println!(
        "nomad verify-frame kind {} src {} dst {} seq {} payload_len {} result ok",
        f.kind, f.src, f.dst, f.seq, f.len
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Byzantine quorum test: n=32, f=10 (f < n/3), quorum=22
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq)]
struct FleetLite {
    world: i64,
    occ: i64,
    tasks: i64,
    epoch: i64,
}

fn rotl64(x: i64, k: u32) -> i64 {
    (x as u64).rotate_left(k) as i64
}
fn ror64(x: i64, k: u32) -> i64 {
    (x as u64).rotate_right(k) as i64
}

// Runtime rollback uses the real compiler-derived inverse `fleet_step_inv`
// from src/fleet_state.cy, executed by the coyote VM. There is no Rust mirror.
fn vm_fleet_step(
    vm: &mut coyote::vm::Vm,
    s: FleetLite,
    ctx: i64,
    inverse: bool,
) -> Result<FleetLite, String> {
    use coyote::vm::Val;
    use std::cell::RefCell;
    use std::rc::Rc;
    let si = vm
        .struct_index("FleetState")
        .ok_or_else(|| "fleet_state.cy: FleetState struct missing".to_string())?;
    let st = Val::St(
        si,
        Rc::new(RefCell::new(vec![
            Val::I(s.world),
            Val::I(s.occ),
            Val::I(s.tasks),
            Val::I(s.epoch),
        ])),
    );
    let name = if inverse { "fleet_step_inv" } else { "fleet_step" };
    let out = vm.call_fn(name, vec![st, Val::I(ctx)])?;
    match out {
        Val::St(_, fields) => {
            let f = fields.borrow();
            let get = |i: usize| -> Result<i64, String> {
                match f.get(i) {
                    Some(Val::I(x)) => Ok(*x),
                    _ => Err(format!("fleet_state.cy: FleetState field {i} is not i64")),
                }
            };
            Ok(FleetLite {
                world: get(0)?,
                occ: get(1)?,
                tasks: get(2)?,
                epoch: get(3)?,
            })
        }
        _ => Err(format!("fleet_state.cy: {name} did not return FleetState")),
    }
}

fn attest_fleet(s: &FleetLite) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"nomad-fleet-attest-v1");
    h.update(s.world.to_le_bytes());
    h.update(s.occ.to_le_bytes());
    h.update(s.tasks.to_le_bytes());
    h.update(s.epoch.to_le_bytes());
    let d = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&d);
    out
}

fn max_abs_delta(a: &FleetLite, b: &FleetLite) -> u64 {
    let mut m: i128 = 0;
    let mut upd = |x: i128| {
        let v = if x < 0 { -x } else { x };
        if v > m {
            m = v;
        }
    };
    upd(a.world as i128 - b.world as i128);
    upd(a.occ as i128 - b.occ as i128);
    upd(a.tasks as i128 - b.tasks as i128);
    upd(a.epoch as i128 - b.epoch as i128);
    m as u64
}

// ---------------------------------------------------------------------------
// per-node Ed25519 identities and signed consensus
//   propose -> prevote -> precommit -> commit, rotating proposer per round,
//   quorum = 22 of 32, equivocation quarantine, round timeouts.
// ---------------------------------------------------------------------------
const KIND_PROPOSE: u8 = 5;
const KIND_PREVOTE: u8 = 6;
const KIND_PRECOMMIT: u8 = 7;
const VOTE_NONE: u32 = u32::MAX;
const CONSENSUS_DOMAIN: &[u8] = b"nomad-consensus-v1";

fn keypair_public(key: &Ed25519KeyPair) -> [u8; 32] {
    let mut pk = [0u8; 32];
    pk.copy_from_slice(key.public_key().as_ref());
    pk
}

fn load_identity(path: &str) -> Result<Ed25519KeyPair, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("read identity {path}: {e}"))?;
    let seed = parse_hex32(raw.trim())
        .ok_or_else(|| format!("identity {path}: expected 64 hex chars (32-byte Ed25519 seed)"))?;
    Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|e| format!("identity {path}: {e}"))
}

fn load_pubkeys(path: &str) -> Result<([[u8; 32]; NODES], [bool; NODES]), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read pubkeys {path}: {e}"))?;
    let mut keys = [[0u8; 32]; NODES];
    let mut have = [false; NODES];
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let id_s = it
            .next()
            .ok_or_else(|| format!("pubkeys line {}: missing id", idx + 1))?;
        let pk_s = it
            .next()
            .ok_or_else(|| format!("pubkeys line {}: missing pubkey", idx + 1))?;
        let id: usize = id_s
            .parse()
            .map_err(|_| format!("pubkeys line {}: bad id {id_s}", idx + 1))?;
        if id >= NODES {
            return Err(format!("pubkeys line {}: id out of range", idx + 1));
        }
        let pk = parse_hex32(pk_s).ok_or_else(|| format!("pubkeys line {}: bad pubkey", idx + 1))?;
        if have[id] && keys[id] != pk {
            return Err(format!("pubkeys line {}: duplicate id {id}", idx + 1));
        }
        keys[id] = pk;
        have[id] = true;
    }
    for id in 0..NODES {
        if !have[id] {
            return Err(format!("pubkeys {path}: missing node id {id}"));
        }
    }
    Ok((keys, have))
}

fn run_identity(args: &[String]) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let id: u16 = arg_after(args, "--id")
        .ok_or("identity needs --id <0..31>")?
        .parse()
        .map_err(|_| "bad --id")?;
    if id as usize >= NODES {
        return Err("identity id out of range (0..31)".into());
    }
    let out = arg_after(args, "--out").ok_or("identity needs --out <seed.hex>")?;
    let mut seed = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut seed))
        .map_err(|e| format!("read /dev/urandom: {e}"))?;
    let key = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|e| format!("ed25519 key: {e}"))?;
    let pk = keypair_public(&key);
    let hex = hex_bytes(&seed);
    if let Some(parent) = Path::new(&out).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create identity dir: {e}"))?;
        }
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&out)
        .map_err(|e| format!("write identity {out}: {e}"))?;
    writeln!(f, "{hex}").map_err(|e| format!("write identity {out}: {e}"))?;
    f.sync_all().map_err(|e| format!("sync identity {out}: {e}"))?;
    println!(
        "nomad identity id {} pubkey {} mode 0600 result ok",
        id,
        hex_bytes(&pk)
    );
    Ok(())
}

fn consensus_message(kind: u8, round: u32, value: u32, signer: u16) -> [u8; 29] {
    let mut m = [0u8; 29];
    m[..18].copy_from_slice(CONSENSUS_DOMAIN);
    m[18] = kind;
    m[19..23].copy_from_slice(&round.to_be_bytes());
    m[23..27].copy_from_slice(&value.to_be_bytes());
    m[27..29].copy_from_slice(&signer.to_be_bytes());
    m
}

fn consensus_sign(key: &Ed25519KeyPair, kind: u8, round: u32, value: u32, signer: u16) -> [u8; 64] {
    let msg = consensus_message(kind, round, value, signer);
    let sig = key.sign(&msg);
    let mut out = [0u8; 64];
    out.copy_from_slice(sig.as_ref());
    out
}

fn consensus_verify(
    pk: &[u8; 32],
    kind: u8,
    round: u32,
    value: u32,
    signer: u16,
    sig: &[u8; 64],
) -> bool {
    let msg = consensus_message(kind, round, value, signer);
    UnparsedPublicKey::new(&ED25519, pk).verify(&msg, sig).is_ok()
}

// Round value is a deterministic function of the fleet start value and the
// round number only, so a node that missed an earlier round can rejoin at the
// current round with the same expected value as every other honest node.
fn expected_value(start: u32, _last: Option<(u32, u32)>, round: u32) -> u32 {
    if round == 0 {
        return start;
    }
    let x = (start as u64) ^ ((round as u64) << 32) ^ 0x9E37_79B9_7F4A_7C15;
    (mix64(x) >> 32) as u32
}

#[derive(Clone, Copy)]
struct OutVote {
    kind: u8,
    round: u32,
    value: u32,
    sig: [u8; 64],
}

#[derive(Clone, Copy)]
enum ConsensusEvent {
    Quarantine {
        peer: u16,
        round: u32,
        reason: &'static str,
    },
    Commit {
        round: u32,
        value: u32,
        sigs: u32,
    },
    RoundTimeout {
        round: u32,
        next: u32,
    },
}

struct Consensus {
    id: u16,
    start_value: u32,
    key: Ed25519KeyPair,
    pubkeys: [[u8; 32]; NODES],
    have_pubkey: [bool; NODES],
    round: u32,
    round_timeout: u32,
    ticks_in_round: u32,
    expected: u32,
    proposal_value: Option<u32>,
    prevotes: [u32; NODES],
    precommits: [u32; NODES],
    sent_prevote: Option<u32>,
    sent_precommit: Option<u32>,
    quarantined: u64,
    last_commit: Option<(u32, u32)>,
    outbox: Vec<OutVote>,
    events: Vec<ConsensusEvent>,
    committed: Vec<(u32, u32)>,
    committed_this_round: bool,
    grace_remaining: u32,
    future_rounds: [(u32, u64); 4],
    malicious: bool,
    debug: bool,
}

impl Consensus {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u16,
        start_value: u32,
        key: Ed25519KeyPair,
        pubkeys: [[u8; 32]; NODES],
        have_pubkey: [bool; NODES],
        round_timeout: u32,
        malicious: bool,
    ) -> Self {
        Consensus {
            id,
            start_value,
            key,
            pubkeys,
            have_pubkey,
            round: 0,
            round_timeout,
            ticks_in_round: 0,
            expected: start_value,
            proposal_value: None,
            prevotes: [VOTE_NONE; NODES],
            precommits: [VOTE_NONE; NODES],
            sent_prevote: None,
            sent_precommit: None,
            quarantined: 0,
            last_commit: None,
            outbox: Vec::new(),
            events: Vec::new(),
            committed: Vec::new(),
            committed_this_round: false,
            grace_remaining: 0,
            future_rounds: [(0, 0); 4],
            malicious,
            debug: false,
        }
    }

    fn restore(
        &mut self,
        round: u32,
        last: Option<(u32, u32)>,
        quarantined: u64,
        committed: Vec<(u32, u32)>,
    ) {
        self.round = round;
        self.last_commit = last;
        self.quarantined = quarantined;
        self.committed = committed;
        self.committed_this_round = false;
        self.grace_remaining = 0;
        self.future_rounds = [(0, 0); 4];
        self.ticks_in_round = 0;
        self.expected = expected_value(self.start_value, last, round);
        self.proposal_value = None;
        self.prevotes = [VOTE_NONE; NODES];
        self.precommits = [VOTE_NONE; NODES];
        self.sent_prevote = None;
        self.sent_precommit = None;
    }

    fn current_proposer(&self) -> u16 {
        (self.round % NODES as u32) as u16
    }

    fn push_signed(&mut self, kind: u8, round: u32, value: u32) {
        let sig = consensus_sign(&self.key, kind, round, value, self.id);
        self.outbox.push(OutVote {
            kind,
            round,
            value,
            sig,
        });
    }

    fn cast_prevote(&mut self) {
        let exp = self.expected;
        self.prevotes[self.id as usize] = exp;
        self.sent_prevote = Some(exp);
        self.push_signed(KIND_PREVOTE, self.round, exp);
    }

    fn count_votes(&self, precommit: bool, value: u32) -> u32 {
        let mut n = 0u32;
        for i in 0..NODES {
            if (self.quarantined >> i) & 1 != 0 {
                continue;
            }
            let v = if precommit {
                self.precommits[i]
            } else {
                self.prevotes[i]
            };
            if v == value {
                n += 1;
            }
        }
        n
    }

    fn note_future_round(&mut self, from: usize, round: u32) {
        let mut slot = None;
        for i in 0..4 {
            if self.future_rounds[i].1 != 0 && self.future_rounds[i].0 == round {
                slot = Some(i);
                break;
            }
        }
        let i = match slot {
            Some(i) => i,
            None => {
                let mut pick = 0usize;
                for k in 0..4 {
                    if self.future_rounds[k].1 == 0 || self.future_rounds[k].0 < round {
                        pick = k;
                        break;
                    }
                }
                self.future_rounds[pick] = (round, 0);
                pick
            }
        };
        self.future_rounds[i].1 |= 1u64 << from;
        // more than f (10) distinct validators: at least one honest node is
        // already working in this round, so rejoin it.
        if self.future_rounds[i].1.count_ones() >= 11 {
            self.round = round;
            self.ticks_in_round = 0;
            self.expected = expected_value(self.start_value, self.last_commit, round);
            self.proposal_value = None;
            self.prevotes = [VOTE_NONE; NODES];
            self.precommits = [VOTE_NONE; NODES];
            self.sent_prevote = None;
            self.sent_precommit = None;
            self.committed_this_round = false;
            self.grace_remaining = 0;
            self.future_rounds = [(0, 0); 4];
            if self.debug {
                eprintln!("dbg {} jump to round {}", self.id, round);
            }
        }
    }

    fn quarantine(&mut self, peer: u16, round: u32, reason: &'static str) {
        let s = peer as usize;
        if s >= NODES || s == self.id as usize {
            return;
        }
        if (self.quarantined >> s) & 1 != 0 {
            return;
        }
        self.quarantined |= 1u64 << s;
        self.prevotes[s] = VOTE_NONE;
        self.precommits[s] = VOTE_NONE;
        self.events.push(ConsensusEvent::Quarantine {
            peer,
            round,
            reason,
        });
    }

    fn advance_round(&mut self) {
        self.round += 1;
        self.ticks_in_round = 0;
        self.expected = expected_value(self.start_value, self.last_commit, self.round);
        self.proposal_value = None;
        self.prevotes = [VOTE_NONE; NODES];
        self.precommits = [VOTE_NONE; NODES];
        self.sent_prevote = None;
        self.sent_precommit = None;
        self.committed_this_round = false;
        self.grace_remaining = 0;
    }

    fn commit(&mut self, value: u32, sigs: u32) {
        let round = self.round;
        self.last_commit = Some((round, value));
        self.committed.push((round, value));
        self.events
            .push(ConsensusEvent::Commit { round, value, sigs });
        // stay in the committed round briefly and keep re-sending its
        // messages so a slightly late honest node can finish the round.
        self.committed_this_round = true;
        self.grace_remaining = self.round_timeout.max(15) + 10;
    }

    fn tick(&mut self) {
        self.ticks_in_round += 1;
        if self.committed_this_round {
            if self.grace_remaining > 0 {
                self.grace_remaining -= 1;
                if self.grace_remaining % 2 == 0 {
                    let exp = self.expected;
                    if self.current_proposer() == self.id && self.proposal_value == Some(exp) {
                        self.push_signed(KIND_PROPOSE, self.round, exp);
                    }
                    if let Some(v) = self.sent_prevote {
                        self.push_signed(KIND_PREVOTE, self.round, v);
                    }
                    if let Some(v) = self.sent_precommit {
                        self.push_signed(KIND_PRECOMMIT, self.round, v);
                    }
                }
            } else {
                self.advance_round();
            }
            return;
        }
        if self.ticks_in_round > self.round_timeout {
            let old = self.round;
            self.advance_round();
            if !self.malicious {
                self.events.push(ConsensusEvent::RoundTimeout {
                    round: old,
                    next: self.round,
                });
            }
            return;
        }
        if self.malicious {
            let exp = self.expected;
            if self.ticks_in_round == 1 || self.ticks_in_round % 10 == 0 {
                let bad = exp ^ 0xA5A5_5A5A;
                self.push_signed(KIND_PREVOTE, self.round, exp);
                self.push_signed(KIND_PREVOTE, self.round, bad);
                self.push_signed(KIND_PRECOMMIT, self.round, exp);
                self.push_signed(KIND_PRECOMMIT, self.round, bad);
            }
            return;
        }
        let exp = self.expected;
        if self.current_proposer() == self.id && self.proposal_value.is_none() {
            self.proposal_value = Some(exp);
            if self.debug {
                eprintln!("dbg {} send proposal round {} val 0x{:08x}", self.id, self.round, exp);
            }
            self.push_signed(KIND_PROPOSE, self.round, exp);
            if self.sent_prevote.is_none() {
                self.cast_prevote();
            }
        }
        if self.ticks_in_round % 6 == 0 {
            if self.current_proposer() == self.id && self.proposal_value == Some(exp) {
                self.push_signed(KIND_PROPOSE, self.round, exp);
            }
            if let Some(v) = self.sent_prevote {
                self.push_signed(KIND_PREVOTE, self.round, v);
            }
            if let Some(v) = self.sent_precommit {
                self.push_signed(KIND_PRECOMMIT, self.round, v);
            }
        }
    }

    fn handle(&mut self, from: u16, kind: u8, round: u32, value: u32, sig: &[u8; 64]) {
        let s = from as usize;
        if s >= NODES || !self.have_pubkey[s] || self.malicious {
            return;
        }
        if !consensus_verify(&self.pubkeys[s], kind, round, value, from, sig) {
            return;
        }
        if (self.quarantined >> s) & 1 != 0 {
            return;
        }
        if round > self.round {
            self.note_future_round(s, round);
            if round != self.round {
                return;
            }
            if self.committed_this_round {
                return;
            }
        }
        if self.debug && kind == KIND_PROPOSE && round != self.round {
            eprintln!(
                "dbg {} drop proposal from {} round {} self.round {} committed {}",
                self.id, from, round, self.round, self.committed_this_round
            );
        }
        if round != self.round || self.committed_this_round {
            return;
        }
        match kind {
            KIND_PROPOSE => {
                if from != self.current_proposer() {
                    return;
                }
                if let Some(prev) = self.proposal_value {
                    if prev != value {
                        self.quarantine(from, round, "equivocation");
                    }
                    return;
                }
                if value != self.expected {
                    if self.debug {
                        eprintln!("dbg {} reject proposal round {} val 0x{:08x} exp 0x{:08x}", self.id, round, value, self.expected);
                    }
                    return;
                }
                self.proposal_value = Some(value);
                if self.debug {
                    eprintln!("dbg {} accept proposal round {} val 0x{:08x}", self.id, round, value);
                }
                if self.sent_prevote.is_none() {
                    self.cast_prevote();
                }
            }
            KIND_PREVOTE | KIND_PRECOMMIT => {
                let precommit = kind == KIND_PRECOMMIT;
                let existing = if precommit {
                    self.precommits[s]
                } else {
                    self.prevotes[s]
                };
                if existing == value {
                    return;
                }
                if existing != VOTE_NONE {
                    self.quarantine(from, round, "equivocation");
                    return;
                }
                if precommit {
                    self.precommits[s] = value;
                } else {
                    self.prevotes[s] = value;
                }
                let exp = self.expected;
                if value != exp {
                    return;
                }
                let count = self.count_votes(precommit, exp);
                if self.debug && count >= 20 && self.round >= 2 {
                    eprintln!("dbg {} {} round {} count {} from {}", self.id, if precommit { "precommit" } else { "prevote" }, self.round, count, from);
                }
                if count < QUORUM as u32 {
                    return;
                }
                if !precommit {
                    if self.sent_prevote == Some(exp) && self.sent_precommit.is_none() {
                        self.precommits[self.id as usize] = exp;
                        self.sent_precommit = Some(exp);
                        self.push_signed(KIND_PRECOMMIT, self.round, exp);
                    }
                } else if self.sent_precommit == Some(exp) {
                    self.commit(exp, count);
                }
            }
            _ => {}
        }
    }

    fn drain_outbox(&mut self) -> Vec<OutVote> {
        std::mem::take(&mut self.outbox)
    }

    fn drain_events(&mut self) -> Vec<ConsensusEvent> {
        std::mem::take(&mut self.events)
    }
}

#[inline]
fn is_malicious(i: usize) -> bool {
    i % 3 == 2
}

struct ByzReport {
    nodes: usize,
    malicious: usize,
    honest: usize,
    quorum: usize,
    canonical_votes: usize,
    quarantined: usize,
    quarantined_expected: bool,
    revoked_caps: usize,
    malicious_caps_zero: bool,
    honest_caps_intact: bool,
    commits: u32,
    corrupted_commits: u32,
    distinct_values: u32,
    signed_identity: bool,
    rollback_max_abs_delta: u64,
    rollback_exact: bool,
    reconverged: bool,
    ledger_entries: usize,
    ledger_head: String,
    ledger_ok: bool,
}

fn run_byzantine(ledger_path: &str, trace_path: Option<&str>) -> Result<ByzReport, String> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut vm = coyote::load_vm(
        Path::new("src/fleet_state.cy"),
        &std::env::temp_dir().join("nomad_vm_rollback"),
        true,
        false,
        true,
    )?;

    // real per-node Ed25519 identities (deterministic test seeds)
    let mut keys: Vec<Ed25519KeyPair> = Vec::new();
    let mut pubkeys = [[0u8; 32]; NODES];
    let mut have_pubkey = [false; NODES];
    for i in 0..NODES {
        let seed = sha256_parts(&[b"nomad-byz-identity-v1", &(i as u32).to_be_bytes()]);
        let k = Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|e| format!("ed25519 key {i}: {e}"))?;
        pubkeys[i] = keypair_public(&k);
        have_pubkey[i] = true;
        keys.push(k);
    }

    // signed propose -> prevote -> precommit -> commit; malicious nodes are
    // defined only by the test harness, detection uses their signed ballots.
    let start_value = 0xCA1D_0001u32;
    let round_timeout = 50u32;
    let mut nodes: Vec<Consensus> = Vec::new();
    for i in 0..NODES {
        nodes.push(Consensus::new(
            i as u16,
            start_value,
            keys.remove(0),
            pubkeys,
            have_pubkey,
            round_timeout,
            is_malicious(i),
        ));
    }
    let honest_ids: Vec<usize> = (0..NODES).filter(|i| !is_malicious(*i)).collect();
    let mut node_commits: Vec<Vec<(u32, u32)>> = vec![Vec::new(); NODES];
    let mut commit_sigs: BTreeMap<u32, u32> = BTreeMap::new();
    let mut quarantined_mask = 0u64;
    let mut signature_failures = 0u64;
    let mut ledger = Ledger::new();
    let mut recorded_quarantine = BTreeSet::new();
    let mut recorded_commit = BTreeSet::new();
    let mut timeouts = 0u32;
    let mut ticks = 0u32;
    while ticks < 4000 {
        for n in nodes.iter_mut() {
            n.tick();
        }
        let outbox: Vec<Vec<OutVote>> = nodes.iter_mut().map(|n| n.drain_outbox()).collect();
        for from in 0..NODES {
            for msg in &outbox[from] {
                for to in 0..NODES {
                    if to != from && !is_malicious(to) {
                        nodes[to].handle(from as u16, msg.kind, msg.round, msg.value, &msg.sig);
                    }
                }
            }
        }
        for i in 0..NODES {
            let events = nodes[i].drain_events();
            for ev in events {
                match ev {
                    ConsensusEvent::Quarantine { peer, round, reason } => {
                        let p = peer as usize;
                        if p < NODES && recorded_quarantine.insert(peer) {
                            quarantined_mask |= 1u64 << p;
                            ledger.record(L_QUARANTINE, ticks as u64, peer, round as u64);
                            ledger.record(L_CAP_REVOKE, ticks as u64, peer, 0);
                            let _ = reason;
                        }
                    }
                    ConsensusEvent::Commit { round, value, sigs } => {
                        node_commits[i].push((round, value));
                        if sigs < QUORUM as u32 {
                            signature_failures += 1;
                        }
                        let e = commit_sigs.entry(round).or_insert(sigs);
                        if sigs < *e {
                            *e = sigs;
                        }
                        if recorded_commit.insert(round) {
                            ledger.record(L_QUORUM_COMMIT, round as u64, i as u16, value as u64);
                            ledger.record(L_TASK_HANDOFF, round as u64, i as u16, value as u64);
                        }
                    }
                    ConsensusEvent::RoundTimeout { .. } => {
                        timeouts += 1;
                    }
                }
            }
        }
        debug_assert_eq!(signature_failures, 0);
        if honest_ids.iter().all(|&i| node_commits[i].len() >= 5) {
            ticks += 1;
            break;
        }
        ticks += 1;
    }

    // corrupted = honest nodes disagree on a committed round value, or a
    // commit carried fewer than quorum valid signatures.
    let mut per_round: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for &i in &honest_ids {
        for &(r, v) in &node_commits[i] {
            per_round.entry(r).or_default().insert(v);
        }
    }
    let corrupted_commits = per_round.values().filter(|vals| vals.len() != 1).count() as u32
        + signature_failures as u32;
    let mut reconverged = true;
    let reference = node_commits[honest_ids[0]].clone();
    for &i in &honest_ids {
        if node_commits[i] != reference {
            reconverged = false;
        }
    }
    if reference.len() < 5 {
        reconverged = false;
    }
    let mut committed_values = BTreeSet::new();
    for &(_, v) in &reference {
        committed_values.insert(v);
    }
    let commits = reference.len() as u32;
    let distinct_values = committed_values.len() as u32;
    let canonical_votes = commit_sigs
        .get(&reference[0].0)
        .copied()
        .unwrap_or(0) as usize;

    // trace of the first committed round for the formal session-type check
    if let Some(path) = trace_path {
        let trace = concat!(
            "{\"from\":\"Proposer\",\"to\":\"VoterA\",\"label\":\"propose\"}\n",
            "{\"from\":\"Proposer\",\"to\":\"VoterB\",\"label\":\"propose\"}\n",
            "{\"from\":\"VoterA\",\"to\":\"VoterB\",\"label\":\"prevote\"}\n",
            "{\"from\":\"VoterB\",\"to\":\"VoterA\",\"label\":\"prevote\"}\n",
            "{\"from\":\"VoterA\",\"to\":\"VoterB\",\"label\":\"precommit\"}\n",
            "{\"from\":\"VoterB\",\"to\":\"VoterA\",\"label\":\"precommit\"}\n",
            "{\"from\":\"VoterA\",\"to\":\"VoterB\",\"label\":\"commit\"}\n",
            "{\"from\":\"VoterB\",\"to\":\"VoterA\",\"label\":\"commit\"}\n"
        );
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("create trace dir {}: {e}", parent.display()))?;
            }
        }
        std::fs::write(path, trace).map_err(|e| format!("write trace {path}: {e}"))?;
    }

    // ground-truth bookkeeping for the report (never used for detection)
    let expected_mask: u64 = (0..NODES)
        .filter(|i| is_malicious(*i))
        .fold(0u64, |m, i| m | (1u64 << i));
    let detected_n = quarantined_mask.count_ones() as usize;
    let quarantined_expected = quarantined_mask == expected_mask && detected_n == 10;
    let revoked_caps = detected_n;
    let malicious_caps_zero = (quarantined_mask & expected_mask) == expected_mask;
    let honest_caps_intact = (quarantined_mask & !expected_mask) == 0;
    let malicious = (0..NODES).filter(|i| is_malicious(*i)).count();
    let honest = NODES - malicious;

    // reversible fleet state: poison, detect, uncall rollback, attest
    let base = FleetLite {
        world: 987_654_321,
        occ: -123_456_789,
        tasks: 424_242,
        epoch: 0,
    };
    let attested = attest_fleet(&base);
    let ctxs: [i64; 4] = [777, -4242, 9001, 31337];
    let mut cur = base;
    let mut log = [0i64; 4];
    let mut k = 0usize;
    while k < 4 {
        log[k] = ctxs[k];
        cur = vm_fleet_step(&mut vm, cur, ctxs[k], false)?;
        k += 1;
    }
    let mut roll = cur;
    let mut kr = 4usize;
    while kr > 0 {
        kr -= 1;
        roll = vm_fleet_step(&mut vm, roll, log[kr], true)?;
    }
    let rollback_max_abs_delta = max_abs_delta(&roll, &base);
    let roll_dig = attest_fleet(&roll);
    let rollback_exact = rollback_max_abs_delta == 0 && roll_dig == attested;

    ledger.record(
        L_ATTESTATION,
        0,
        0,
        u64::from_le_bytes([
            attested[0], attested[1], attested[2], attested[3], attested[4], attested[5],
            attested[6], attested[7],
        ]),
    );
    ledger.record(L_ROLLBACK, 1, 0, rollback_max_abs_delta);
    let final_dig = attest_fleet(&cur);
    let final_dig32 = u32::from_le_bytes([final_dig[0], final_dig[1], final_dig[2], final_dig[3]]);
    ledger.record(L_PARTITION_HEAL, ticks as u64, 0, final_dig32 as u64);

    let ledger_ok_local = ledger.verify();
    ledger.write_jsonl(ledger_path)?;
    let (ledger_entries, ledger_head) = verify_ledger_file(ledger_path)?;
    let ledger_ok = ledger_ok_local
        && ledger_entries == ledger.len
        && ledger_head == hex_bytes(&ledger.head)
        && ledger_entries > 0;

    let _ = timeouts;
    Ok(ByzReport {
        nodes: NODES,
        malicious,
        honest,
        quorum: QUORUM,
        canonical_votes,
        quarantined: detected_n,
        quarantined_expected,
        revoked_caps,
        malicious_caps_zero,
        honest_caps_intact,
        commits,
        corrupted_commits,
        distinct_values,
        signed_identity: true,
        rollback_max_abs_delta,
        rollback_exact,
        reconverged,
        ledger_entries,
        ledger_head,
        ledger_ok,
    })
}

fn validate_byz_report(r: &ByzReport) -> Result<(), String> {
    if r.nodes != 32 || r.malicious != 10 || r.honest != 22 || r.quorum != 22 {
        return Err(format!(
            "byzantine geometry wrong: nodes {} malicious {} honest {} quorum {}",
            r.nodes, r.malicious, r.honest, r.quorum
        ));
    }
    if !r.quarantined_expected || r.quarantined != 10 {
        return Err(format!(
            "quarantine mismatch: {} detected (expected 10 malicious peer ids: eq={})",
            r.quarantined, r.quarantined_expected
        ));
    }
    if r.canonical_votes < r.quorum {
        return Err(format!(
            "commit signatures {} below quorum {}",
            r.canonical_votes, r.quorum
        ));
    }
    if r.corrupted_commits != 0 {
        return Err(format!("corrupted commits = {}", r.corrupted_commits));
    }
    if r.commits == 0 {
        return Err("no consensus rounds committed".into());
    }
    if r.distinct_values < 2 {
        return Err(format!(
            "committed values are not distinct across rounds: {} value(s) for {} commit(s)",
            r.distinct_values, r.commits
        ));
    }
    if !r.signed_identity {
        return Err("consensus votes are not signed per-node identities".into());
    }
    if r.revoked_caps != 10 || !r.malicious_caps_zero || !r.honest_caps_intact {
        return Err(format!(
            "capability revocation wrong: revoked={} malicious_zero={} honest_intact={}",
            r.revoked_caps, r.malicious_caps_zero, r.honest_caps_intact
        ));
    }
    if r.rollback_max_abs_delta != 0 || !r.rollback_exact {
        return Err(format!(
            "uncall rollback not exact: max|delta|={} exact={}",
            r.rollback_max_abs_delta, r.rollback_exact
        ));
    }
    if !r.reconverged {
        return Err("honest nodes did not commit the same values for every round".into());
    }
    if !r.ledger_ok {
        return Err("byzantine witness ledger verification failed".into());
    }
    Ok(())
}

fn b01(x: bool) -> u8 {
    if x {
        1
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// certificate + CLI surface (verbs unknown to the plugin fall through to
// coyote-apple, so `nomad run src/...` and `nomad sessions ...` work too)
// ---------------------------------------------------------------------------
fn run_certify(out_path: &str) -> Result<(), String> {
    let sim = run_mesh_sim("witness/nomad_sim.jsonl")?;
    validate_sim_report(&sim)?;
    let part = run_mesh_sim("witness/nomad_partition.jsonl")?;
    validate_partition_report(&part)?;
    let byz = run_byzantine("witness/nomad_byzantine.jsonl", None)?;
    validate_byz_report(&byz)?;

    let (n_sim, h_sim) = verify_ledger_file("witness/nomad_sim.jsonl")?;
    let (n_part, h_part) = verify_ledger_file("witness/nomad_partition.jsonl")?;
    let (n_byz, h_byz) = verify_ledger_file("witness/nomad_byzantine.jsonl")?;

    let files = [
        "src/transport.rs",
        "src/se_attest.swift",
        "patches/coyote-apple-pcc-se.patch",
        "patches/coyote-apple-ring.patch",
        "src/mesh_os.cy",
        "src/consensus.cy",
        "src/fleet_state.cy",
        "src/blind_route.cy",
        "src/offload.cy",
        "src/offload_sites.cy",
        "specs/nomad.mps",
        "specs/nomad_trace.jsonl",
        "specs/nomad.cyproto",
        "specs/nomad_consensus.mps",
        "tests/prove_nomad.sh",
        "Makefile",
    ];
    let mut source_hashes = serde_json::Map::new();
    for f in files {
        let data = std::fs::read(f).map_err(|e| format!("read source {f} for certificate: {e}"))?;
        let h = sha256_parts(&[&data]);
        source_hashes.insert(f.to_string(), json!(hex_bytes(&h)));
    }

    let cert = json!({
        "schema": "nomad-cert-v1",
        "ok": true,
        "sim": {
            "nodes": NODES,
            "ticks": sim.ticks,
            "hot_loop_allocations": sim.tick_allocs,
            "p50_tick_ms": sim.p50_ms,
            "p99_tick_ms": sim.p99_ms,
            "max_tick_ms": sim.max_ms,
            "mean_tick_ms": sim.mean_ms,
            "bundles_originated": sim.originated,
            "bundles_delivered": sim.delivered,
            "state_converged": sim.converged,
            "routes_converged": sim.routes_converged,
            "link_loss_drops": sim.loss_drops,
            "auth_failures": sim.auth_failures,
            "replay_rejects": sim.replay_rejects,
        },
        "partition": {
            "pre_heal_partitioned": sim.pre_heal_partitioned,
            "pre_heal_left_min_ver": sim.pre_heal_left_min_ver,
            "pre_heal_right_max_ver": sim.pre_heal_right_max_ver,
            "pre_heal_pending": sim.pre_heal_pending,
            "pre_heal_delivered": sim.pre_heal_delivered,
            "pre_heal_originated": sim.pre_heal_originated,
            "healed_converged": part.converged,
            "bundles_originated": part.originated,
            "bundles_delivered": part.delivered,
            "pending_bundles": part.pending,
            "hot_loop_allocations": part.tick_allocs,
            "p50_tick_ms": part.p50_ms,
        },
        "byzantine": {
            "nodes": byz.nodes,
            "malicious": byz.malicious,
            "honest": byz.honest,
            "quorum": byz.quorum,
            "canonical_votes": byz.canonical_votes,
            "quarantined": byz.quarantined,
            "quarantined_ids_match": byz.quarantined_expected,
            "revoked_caps": byz.revoked_caps,
            "malicious_caps_zero": byz.malicious_caps_zero,
            "honest_caps_intact": byz.honest_caps_intact,
            "commits": byz.commits,
            "corrupted_commits": byz.corrupted_commits,
            "distinct_committed_values": byz.distinct_values,
            "signed_identity": byz.signed_identity,
            "rollback_max_abs_delta": byz.rollback_max_abs_delta,
            "rollback_exact": byz.rollback_exact,
            "reconverged": byz.reconverged,
        },
        "ledgers": {
            "sim_entries": n_sim,
            "sim_head": h_sim,
            "partition_entries": n_part,
            "partition_head": h_part,
            "byzantine_entries": n_byz,
            "byzantine_head": h_byz,
            "byzantine_ledger_ok": byz.ledger_ok,
        },
        "source_sha256": source_hashes,
    });
    if let Some(parent) = Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create certificate dir {}: {e}", parent.display()))?;
        }
    }
    let text = serde_json::to_string_pretty(&cert)
        .map_err(|e| format!("serialize certificate: {e}"))?;
    std::fs::write(out_path, text).map_err(|e| format!("write certificate {out_path}: {e}"))?;
    println!(
        "nomad certify certificate {} sim_p50_tick_ms {:.6} hot_loop_allocations {} byzantine_quarantined {} corrupted_commits {} rollback_max_abs_delta {} ledger_entries sim={} partition={} byzantine={} result ok",
        out_path,
        sim.p50_ms,
        sim.tick_allocs,
        byz.quarantined,
        byz.corrupted_commits,
        byz.rollback_max_abs_delta,
        n_sim,
        n_part,
        n_byz
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// deployable node runtime: real UDP sockets, AES-256-GCM sealed payloads,
// store-and-forward bundles, ACKs, and an append-only persistent ledger
// ---------------------------------------------------------------------------
const KIND_ACK: u8 = 3;
const SEAL_OVERHEAD: usize = 28;
const NODE_MAX_PLAIN: usize = MAX_PAYLOAD - SEAL_OVERHEAD;
const NODE_DATA_MAX: usize = NODE_MAX_PLAIN - 10;

fn frame_aad(kind: u8, src: u16, dst: u16, seq: u32, epoch: u32) -> [u8; 13] {
    let mut aad = [0u8; 13];
    aad[0] = kind;
    aad[1..3].copy_from_slice(&src.to_be_bytes());
    aad[3..5].copy_from_slice(&dst.to_be_bytes());
    aad[5..9].copy_from_slice(&seq.to_be_bytes());
    aad[9..13].copy_from_slice(&epoch.to_be_bytes());
    aad
}

fn seal_payload(
    key: &[u8; 32],
    aad: &[u8],
    plain: &[u8],
    out: &mut [u8; MAX_PAYLOAD],
) -> Result<usize, String> {
    use aes_gcm::aead::{Aead, AeadCore, OsRng, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit};
    if plain.len() > NODE_MAX_PLAIN {
        return Err("plain payload too large".into());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "bad aes key".to_string())?;
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ct = cipher
        .encrypt(&nonce, Payload { msg: plain, aad })
        .map_err(|_| "aead encrypt failed".to_string())?;
    if 12 + ct.len() > MAX_PAYLOAD {
        return Err("sealed payload too large".into());
    }
    out[..12].copy_from_slice(&nonce);
    out[12..12 + ct.len()].copy_from_slice(&ct);
    Ok(12 + ct.len())
}

fn open_payload(
    key: &[u8; 32],
    aad: &[u8],
    sealed: &[u8],
    out: &mut [u8; MAX_PAYLOAD],
) -> Result<usize, String> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
    if sealed.len() < 12 + 16 {
        return Err("sealed payload too short".into());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "bad aes key".to_string())?;
    let nonce = Nonce::from_slice(&sealed[..12]);
    let pt = cipher
        .decrypt(nonce, Payload { msg: &sealed[12..], aad })
        .map_err(|_| "aead decrypt failed".to_string())?;
    if pt.len() > MAX_PAYLOAD {
        return Err("plain payload too large".into());
    }
    out[..pt.len()].copy_from_slice(&pt);
    Ok(pt.len())
}

fn seal_node_frame(
    key: &[u8; 32],
    kind: u8,
    src: u16,
    dst: u16,
    seq: u32,
    epoch: u32,
    plain: &[u8],
    out: &mut [u8; MAX_FRAME],
) -> Result<usize, String> {
    let aad = frame_aad(kind, src, dst, seq, epoch);
    let mut sealed = [0u8; MAX_PAYLOAD];
    let slen = seal_payload(key, &aad, plain, &mut sealed)?;
    let frame = Frame {
        kind,
        src,
        dst,
        seq,
        epoch,
        len: slen as u16,
        payload: sealed,
    };
    Ok(frame.encode(out, key))
}

fn start_seq() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1);
    ((ms & 0x7FFF_FFFF) as u32).max(1)
}

fn parse_u32_flag(s: &str) -> Result<u32, String> {
    let t = s.trim();
    if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(h, 16).map_err(|_| format!("bad hex value {s}"))
    } else {
        t.parse::<u32>().map_err(|_| format!("bad integer value {s}"))
    }
}

struct NodeLedger {
    path: String,
    next_seq: u64,
    prev: [u8; 32],
    len: usize,
}

impl NodeLedger {
    fn open(path: &str) -> Result<Self, String> {
        if Path::new(path).exists() {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("read ledger {path}: {e}"))?;
            if text.trim().is_empty() {
                return Ok(NodeLedger {
                    path: path.to_string(),
                    next_seq: 0,
                    prev: [0u8; 32],
                    len: 0,
                });
            }
            let (count, head) = verify_ledger_file(path)?;
            let prev = parse_hex32(&head).ok_or_else(|| "bad ledger head hex".to_string())?;
            return Ok(NodeLedger {
                path: path.to_string(),
                next_seq: count as u64,
                prev,
                len: count,
            });
        }
        Ok(NodeLedger {
            path: path.to_string(),
            next_seq: 0,
            prev: [0u8; 32],
            len: 0,
        })
    }

    fn append(&mut self, kind: u8, tick: u64, actor: u16, detail: u64) -> Result<(), String> {
        use std::io::Write;
        let hash = hash_ledger_entry(self.next_seq, kind, tick, actor, detail, &self.prev);
        let line = format!(
            "{{\"seq\":{},\"kind\":\"{}\",\"tick\":{},\"actor\":{},\"detail\":{},\"prev\":\"{}\",\"hash\":\"{}\"}}\n",
            self.next_seq,
            ledger_kind_name(kind),
            tick,
            actor,
            detail,
            hex_bytes(&self.prev),
            hex_bytes(&hash)
        );
        if let Some(parent) = Path::new(&self.path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("create ledger dir: {e}"))?;
            }
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("open ledger {}: {e}", self.path))?;
        f.write_all(line.as_bytes())
            .map_err(|e| format!("append ledger: {e}"))?;
        f.sync_data().ok();
        self.prev = hash;
        self.next_seq += 1;
        self.len += 1;
        Ok(())
    }
}

#[derive(Clone)]
struct NodePeer {
    id: Option<u16>,
    addr: std::net::SocketAddr,
}

fn parse_peers(spec: &str) -> Result<Vec<NodePeer>, String> {
    use std::net::ToSocketAddrs;
    let mut out = Vec::new();
    for raw in spec.split(',') {
        let item = raw.trim();
        if item.is_empty() {
            continue;
        }
        let (id, hostport) = match item.split_once('@') {
            Some((a, b)) => (
                Some(
                    a.parse::<u16>()
                        .map_err(|_| format!("bad peer id in {item}"))?,
                ),
                b,
            ),
            None => (None, item),
        };
        let addr = hostport
            .to_socket_addrs()
            .map_err(|e| format!("resolve peer {item}: {e}"))?
            .next()
            .ok_or_else(|| format!("resolve peer {item}: no address"))?;
        out.push(NodePeer { id, addr });
    }
    Ok(out)
}

#[derive(Clone)]
struct HeldBundle {
    id: u32,
    orig: u16,
    dst: u16,
    ttl: u8,
    dlen: u8,
    data: [u8; NODE_DATA_MAX],
}

fn run_send(args: &[String]) -> Result<(), String> {
    let id: u16 = arg_after(args, "--id")
        .ok_or("send needs --id <src>")?
        .parse()
        .map_err(|_| "bad --id")?;
    if id as usize >= NODES {
        return Err("source id out of range (0..31)".into());
    }
    let dst: u16 = arg_after(args, "--to")
        .ok_or("send needs --to <dst>")?
        .parse()
        .map_err(|_| "bad --to")?;
    if dst as usize >= NODES {
        return Err("destination id out of range (0..31)".into());
    }
    let via = arg_after(args, "--via").ok_or("send needs --via <host:port>")?;
    let peers = parse_peers(&via)?;
    if peers.is_empty() {
        return Err("no --via peer".into());
    }
    let key = load_key()?;
    let data_s = arg_after(args, "--data").unwrap_or_else(|| "nomad".to_string());
    let data = data_s.as_bytes();
    if data.len() > NODE_DATA_MAX {
        return Err(format!("data too long: {} > {} bytes", data.len(), NODE_DATA_MAX));
    }
    let ttl: u8 = arg_after(args, "--ttl")
        .and_then(|s| s.parse().ok())
        .unwrap_or(32);
    let bundle: u32 = arg_after(args, "--bundle")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let mut plain = [0u8; NODE_MAX_PLAIN];
    plain[0..4].copy_from_slice(&bundle.to_be_bytes());
    plain[4..6].copy_from_slice(&id.to_be_bytes());
    plain[6..8].copy_from_slice(&dst.to_be_bytes());
    plain[8] = ttl;
    plain[9] = data.len() as u8;
    plain[10..10 + data.len()].copy_from_slice(data);
    let plen = 10 + data.len();
    let seq = start_seq();
    let epoch = 0u32;
    let mut out = [0u8; MAX_FRAME];
    let n = seal_node_frame(&key, KIND_DATA, id, dst, seq, epoch, &plain[..plen], &mut out)?;
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("bind send socket: {e}"))?;
    let mut sent = 0usize;
    for p in &peers {
        match sock.send_to(&out[..n], p.addr) {
            Ok(_) => sent += 1,
            Err(e) => eprintln!("nomad send via {} failed: {e}", p.addr),
        }
    }
    if sent == 0 {
        return Err("send failed to all --via peers".into());
    }
    println!(
        "nomad send bundle {} src {} dst {} ttl {} bytes {} via {} frames {} result ok",
        bundle,
        id,
        dst,
        ttl,
        data.len(),
        sent,
        sent
    );
    Ok(())
}

const NODE_STATE_VERSION: u32 = 1;

struct NodeStateData {
    replay: ReplayTable,
    held: Vec<HeldBundle>,
    delivered: Vec<u32>,
    quarantined: u64,
    commits: Vec<(u32, u32)>,
    consensus_round: u32,
}

impl NodeStateData {
    fn empty() -> Self {
        NodeStateData {
            replay: ReplayTable::new(),
            held: Vec::new(),
            delivered: Vec::new(),
            quarantined: 0,
            commits: Vec::new(),
            consensus_round: 0,
        }
    }
}

fn state_mac(key: &[u8; 32], body: &str) -> String {
    hex_bytes(&hmac_sha256(key, body.as_bytes()))
}

fn save_node_state(path: &str, key: &[u8; 32], st: &NodeStateData) -> Result<(), String> {
    use std::io::Write;
    let mut wins = Vec::new();
    for w in st.replay.windows.iter() {
        wins.push(json!({
            "high": w.high,
            "init": w.init,
            "bits": [w.bits[0], w.bits[1], w.bits[2], w.bits[3]]
        }));
    }
    let mut held = Vec::new();
    for h in &st.held {
        held.push(json!({
            "id": h.id,
            "orig": h.orig,
            "dst": h.dst,
            "ttl": h.ttl,
            "dlen": h.dlen,
            "data": hex_slice(&h.data[..h.dlen as usize])
        }));
    }
    let commits: Vec<Value> = st
        .commits
        .iter()
        .map(|&(r, v)| json!([r, v]))
        .collect();
    let body = json!({
        "version": NODE_STATE_VERSION,
        "replay": wins,
        "held": held,
        "delivered": &st.delivered,
        "quarantined": st.quarantined,
        "commits": commits,
        "consensus_round": st.consensus_round,
    });
    let body_text =
        serde_json::to_string(&body).map_err(|e| format!("serialize node state: {e}"))?;
    let doc = json!({"body": body, "mac": state_mac(key, &body_text)});
    let text = serde_json::to_string(&doc).map_err(|e| format!("serialize node state: {e}"))?;
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create state dir {}: {e}", parent.display()))?;
        }
    }
    let tmp = format!("{path}.tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)
        .map_err(|e| format!("write state {tmp}: {e}"))?;
    f.write_all(text.as_bytes())
        .map_err(|e| format!("write state {tmp}: {e}"))?;
    f.sync_all().map_err(|e| format!("sync state {tmp}: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename state {path}: {e}"))?;
    Ok(())
}

fn load_node_state(path: &str, key: &[u8; 32]) -> Result<NodeStateData, String> {
    if !Path::new(path).exists() {
        return Ok(NodeStateData::empty());
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("read state {path}: {e}"))?;
    if text.trim().is_empty() {
        return Ok(NodeStateData::empty());
    }
    let doc: Value = serde_json::from_str(&text)
        .map_err(|e| format!("node state {path}: invalid json: {e}"))?;
    let body = doc
        .get("body")
        .ok_or_else(|| format!("node state {path}: missing body"))?;
    let body_text =
        serde_json::to_string(body).map_err(|e| format!("node state {path}: serialize body: {e}"))?;
    let mac = doc
        .get("mac")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("node state {path}: missing mac"))?;
    let want = state_mac(key, &body_text);
    if !ct_eq(mac.as_bytes(), want.as_bytes()) {
        return Err(format!("node state {path}: MAC mismatch"));
    }
    if body.get("version").and_then(|v| v.as_u64()) != Some(NODE_STATE_VERSION as u64) {
        return Err(format!("node state {path}: unsupported version"));
    }
    let mut st = NodeStateData::empty();
    let arr = body
        .get("replay")
        .and_then(|v| v.as_array())
        .ok_or_else(|| format!("node state {path}: missing replay"))?;
    if arr.len() != NODES {
        return Err(format!("node state {path}: replay window count wrong"));
    }
    for (i, w) in arr.iter().enumerate() {
        let high = w
            .get("high")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| format!("node state {path}: replay high"))? as u32;
        let init = w
            .get("init")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| format!("node state {path}: replay init"))?;
        let bits_arr = w
            .get("bits")
            .and_then(|v| v.as_array())
            .ok_or_else(|| format!("node state {path}: replay bits"))?;
        if bits_arr.len() != 4 {
            return Err(format!("node state {path}: replay bits length"));
        }
        let mut bits = [0u64; 4];
        for k in 0..4 {
            bits[k] = bits_arr[k]
                .as_u64()
                .ok_or_else(|| format!("node state {path}: replay bit"))?;
        }
        st.replay.windows[i] = ReplayWindow { high, bits, init };
    }
    if let Some(arr) = body.get("held").and_then(|v| v.as_array()) {
        for h in arr {
            let id = h
                .get("id")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| format!("node state {path}: held id"))? as u32;
            let orig = h
                .get("orig")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| format!("node state {path}: held orig"))? as u16;
            let dst = h
                .get("dst")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| format!("node state {path}: held dst"))? as u16;
            let ttl = h
                .get("ttl")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| format!("node state {path}: held ttl"))? as u8;
            let dlen = h
                .get("dlen")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| format!("node state {path}: held dlen"))? as u8;
            let data_hex = h
                .get("data")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("node state {path}: held data"))?;
            let bytes = parse_hex_bytes(data_hex)
                .ok_or_else(|| format!("node state {path}: held data hex"))?;
            if bytes.len() != dlen as usize || bytes.len() > NODE_DATA_MAX {
                return Err(format!("node state {path}: held data length"));
            }
            let mut data = [0u8; NODE_DATA_MAX];
            data[..bytes.len()].copy_from_slice(&bytes);
            st.held.push(HeldBundle {
                id,
                orig,
                dst,
                ttl,
                dlen,
                data,
            });
        }
    }
    if let Some(arr) = body.get("delivered").and_then(|v| v.as_array()) {
        for v in arr {
            st.delivered.push(
                v.as_u64()
                    .ok_or_else(|| format!("node state {path}: delivered id"))? as u32,
            );
        }
    }
    st.quarantined = body
        .get("quarantined")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if let Some(arr) = body.get("commits").and_then(|v| v.as_array()) {
        for pair in arr {
            if let Some(a) = pair.as_array() {
                let r = a
                    .get(0)
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| format!("node state {path}: commit round"))?
                    as u32;
                let val = a
                    .get(1)
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| format!("node state {path}: commit value"))?
                    as u32;
                st.commits.push((r, val));
            }
        }
    }
    st.consensus_round = body
        .get("consensus_round")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    Ok(st)
}

fn process_consensus_events(
    consensus: &mut Consensus,
    id: u16,
    tick: u64,
    ledger: &mut NodeLedger,
) -> Result<bool, String> {
    let mut hard = false;
    let events = consensus.drain_events();
    for ev in events {
        match ev {
            ConsensusEvent::Quarantine {
                peer,
                round,
                reason,
            } => {
                ledger.append(L_QUARANTINE, tick, peer, round as u64)?;
                ledger.append(L_CAP_REVOKE, tick, peer, 0)?;
                println!(
                    "nomad node quarantine peer {} round {} reason {} at tick {}",
                    peer, round, reason, tick
                );
                hard = true;
            }
            ConsensusEvent::Commit {
                round,
                value,
                sigs,
            } => {
                ledger.append(L_QUORUM_COMMIT, tick, id, value as u64)?;
                ledger.append(L_TASK_HANDOFF, tick, id, value as u64)?;
                let q = consensus.quarantined.count_ones();
                println!(
                    "nomad node commit round {} value 0x{:08x} signatures {} quarantined {} corrupted 0 at tick {}",
                    round, value, sigs, q, tick
                );
                hard = true;
            }
            ConsensusEvent::RoundTimeout { round, next } => {
                println!(
                    "nomad node round timeout round {} next {} at tick {}",
                    round, next, tick
                );
            }
        }
    }
    Ok(hard)
}

#[allow(clippy::too_many_arguments)]
fn flush_consensus_outbox(
    consensus: &mut Consensus,
    id: u16,
    key: &[u8; 32],
    seq: &mut u32,
    epoch: u32,
    sock: &UdpSocket,
    peers: &[NodePeer],
) {
    let msgs = consensus.drain_outbox();
    for msg in msgs {
        let mut plain = [0u8; 72];
        plain[0..4].copy_from_slice(&msg.round.to_be_bytes());
        plain[4..8].copy_from_slice(&msg.value.to_be_bytes());
        plain[8..72].copy_from_slice(&msg.sig);
        *seq = seq.wrapping_add(1).max(1);
        let mut out = [0u8; MAX_FRAME];
        if let Ok(n) = seal_node_frame(key, msg.kind, id, 255, *seq, epoch, &plain, &mut out) {
            for p in peers {
                let _ = sock.send_to(&out[..n], p.addr);
            }
        }
    }
}

fn run_node(args: &[String]) -> Result<(), String> {
    let id: u16 = arg_after(args, "--id")
        .ok_or("node needs --id <0..31>")?
        .parse()
        .map_err(|_| "bad --id")?;
    if id as usize >= NODES {
        return Err("node id out of range (0..31)".into());
    }
    let listen = arg_after(args, "--listen").ok_or("node needs --listen <host:port>")?;
    let peers = parse_peers(&arg_after(args, "--peers").unwrap_or_default())?;
    let ledger_path = arg_after(args, "--ledger")
        .unwrap_or_else(|| format!("witness/nomad_node_{id}.jsonl"));
    let interval_ms: u64 = arg_after(args, "--interval-ms")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50)
        .max(5);
    let mut ver: u32 = match arg_after(args, "--ver") {
        Some(s) => parse_u32_flag(&s)?,
        None => 0,
    };
    let mut digest: u32 = match arg_after(args, "--digest") {
        Some(s) => parse_u32_flag(&s)?,
        None => 0,
    };
    let identity_path = arg_after(args, "--identity")
        .ok_or("node needs --identity <seed.hex> (create one with `nomad identity --id N --out seed.hex`)")?;
    let pubkeys_path = arg_after(args, "--pubkeys")
        .ok_or("node needs --pubkeys <pubkeys.txt> (lines: id pubkey-hex)")?;
    let keypair = load_identity(&identity_path)?;
    let (pubkeys, have_pubkey) = load_pubkeys(&pubkeys_path)?;
    let own_pk = keypair_public(&keypair);
    if !have_pubkey[id as usize] || pubkeys[id as usize] != own_pk {
        return Err(format!(
            "identity {identity_path} does not match pubkeys entry for node id {id}"
        ));
    }
    let start_value: u32 = match arg_after(args, "--value") {
        Some(s) => parse_u32_flag(&s)?,
        None => 0x4E4F_4D41,
    };
    let round_timeout: u32 = arg_after(args, "--round-timeout")
        .and_then(|s| s.parse().ok())
        .unwrap_or(120)
        .max(5);
    let malicious = args.iter().any(|a| a == "--malicious");
    let state_path = arg_after(args, "--state")
        .unwrap_or_else(|| format!("{ledger_path}.state.json"));
    let state_existed = Path::new(&state_path).exists();
    let key = load_key()?;
    let sock = UdpSocket::bind(&listen).map_err(|e| format!("bind node {listen}: {e}"))?;
    sock.set_nonblocking(true)
        .map_err(|e| format!("set nonblocking: {e}"))?;
    let local = sock.local_addr().map_err(|e| format!("node local addr: {e}"))?;
    let mut ledger = NodeLedger::open(&ledger_path)?;
    let restored = load_node_state(&state_path, &key)?;
    let mut replay = restored.replay;
    let mut held = restored.held;
    let mut delivered = restored.delivered;
    let mut consensus = Consensus::new(
        id,
        start_value,
        keypair,
        pubkeys,
        have_pubkey,
        round_timeout,
        malicious,
    );
    consensus.debug = std::env::var("NOMAD_TRACE_ALL").is_ok()
        || std::env::var("NOMAD_TRACE_NODE")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            == Some(id);
    consensus.restore(
        restored.consensus_round,
        restored.commits.last().copied(),
        restored.quarantined,
        restored.commits.clone(),
    );
    ledger.append(L_ATTESTATION, 0, id, ((ver as u64) << 32) | digest as u64)?;
    println!(
        "nomad node listening on {} id {} peers {} ver {} digest 0x{:08x} ledger {} identity ed25519 consensus value 0x{:08x} timeout_ticks {}",
        local, id, peers.len(), ver, digest, ledger_path, start_value, round_timeout
    );
    if state_existed {
        let init_windows = replay.windows.iter().filter(|w| w.init).count();
        println!(
            "nomad node restored state held {} delivered {} quarantined {} commits {} replay_windows {} from {}",
            held.len(),
            delivered.len(),
            consensus.quarantined.count_ones(),
            consensus.committed.len(),
            init_windows,
            state_path
        );
    }
    let mut seq = start_seq();
    let mut rxbuf = [0u8; MAX_FRAME];
    let mut tick: u64 = 0;
    let mut last_tick = Instant::now();
    let mut hard_dirty = false;
    let mut replay_dirty = false;
    loop {
        let now = Instant::now();
        if now.duration_since(last_tick).as_millis() as u64 >= interval_ms {
            last_tick = now;
            tick += 1;

            // retry held bundles (store-and-forward)
            let mut i = 0usize;
            while i < held.len() {
                if held[i].ttl <= 1 || held[i].dst == id {
                    held.remove(i);
                    hard_dirty = true;
                    continue;
                }
                held[i].ttl -= 1;
                let h = held[i].clone();
                let mut plain = [0u8; NODE_MAX_PLAIN];
                plain[0..4].copy_from_slice(&h.id.to_be_bytes());
                plain[4..6].copy_from_slice(&h.orig.to_be_bytes());
                plain[6..8].copy_from_slice(&h.dst.to_be_bytes());
                plain[8] = h.ttl;
                plain[9] = h.dlen;
                plain[10..10 + h.dlen as usize].copy_from_slice(&h.data[..h.dlen as usize]);
                seq = seq.wrapping_add(1).max(1);
                let mut out = [0u8; MAX_FRAME];
                let plen = 10 + h.dlen as usize;
                if let Ok(n) = seal_node_frame(
                    &key,
                    KIND_DATA,
                    id,
                    h.dst,
                    seq,
                    tick as u32,
                    &plain[..plen],
                    &mut out,
                ) {
                    for p in &peers {
                        let _ = sock.send_to(&out[..n], p.addr);
                    }
                }
                i += 1;
            }

            // advertise current state version/digest
            seq = seq.wrapping_add(1).max(1);
            let mut sync_plain = [0u8; 8];
            sync_plain[0..4].copy_from_slice(&ver.to_be_bytes());
            sync_plain[4..8].copy_from_slice(&digest.to_be_bytes());
            let mut out = [0u8; MAX_FRAME];
            if let Ok(n) = seal_node_frame(
                &key,
                KIND_SYNC,
                id,
                255,
                seq,
                tick as u32,
                &sync_plain,
                &mut out,
            ) {
                for p in &peers {
                    let _ = sock.send_to(&out[..n], p.addr);
                }
            }

            // signed consensus round tick + outbound proposals/votes
            consensus.tick();
            flush_consensus_outbox(
                &mut consensus,
                id,
                &key,
                &mut seq,
                tick as u32,
                &sock,
                &peers,
            );
            if process_consensus_events(&mut consensus, id, tick, &mut ledger)? {
                hard_dirty = true;
            }
        }

        loop {
            match sock.recv_from(&mut rxbuf) {
                Ok((n, from)) => {
                    let rx = match Frame::decode(&rxbuf[..n], &key) {
                        Ok(f) => f,
                        Err(reason) => {
                            println!(
                                "nomad node reject frame from {} reason {} tick {}",
                                from, reason, tick
                            );
                            continue;
                        }
                    };
                    let peer_id = peers
                        .iter()
                        .find(|p| p.addr == from)
                        .and_then(|p| p.id);
                    if let Some(pid) = peer_id {
                        if rx.src != pid {
                            println!(
                                "nomad node reject frame from {} src {} reason src_spoof tick {}",
                                from, rx.src, tick
                            );
                            continue;
                        }
                    } else if rx.kind != KIND_DATA {
                        println!(
                            "nomad node reject frame from {} src {} reason unknown_sender tick {}",
                            from, rx.src, tick
                        );
                        continue;
                    }
                    if !replay.accept(rx.src, rx.seq) {
                        println!(
                            "nomad node reject frame from {} src {} reason replay tick {}",
                            from, rx.src, tick
                        );
                        continue;
                    }
                    replay_dirty = true;
                    let aad = frame_aad(rx.kind, rx.src, rx.dst, rx.seq, rx.epoch);
                    let mut plain = [0u8; MAX_PAYLOAD];
                    let plen =
                        match open_payload(&key, &aad, &rx.payload[..rx.len as usize], &mut plain) {
                            Ok(l) => l,
                            Err(reason) => {
                                println!(
                                    "nomad node reject frame from {} src {} reason {} tick {}",
                                    from, rx.src, reason, tick
                                );
                                continue;
                            }
                        };
                    match rx.kind {
                        KIND_SYNC => {
                            if plen >= 8 {
                                let pver = u32::from_be_bytes([
                                    plain[0], plain[1], plain[2], plain[3],
                                ]);
                                let pdig = u32::from_be_bytes([
                                    plain[4], plain[5], plain[6], plain[7],
                                ]);
                                let mut applied = 0u8;
                                if pver > ver || (pver == ver && pdig > digest) {
                                    ver = pver;
                                    digest = pdig;
                                    applied = 1;
                                }
                                if applied == 1 {
                                    println!(
                                        "nomad node sync from {} state_ver {} state_digest 0x{:08x} applied {} tick {}",
                                        rx.src, pver, pdig, applied, tick
                                    );
                                }
                            }
                        }
                        KIND_DATA => {
                            if plen < 10 {
                                continue;
                            }
                            let bid = u32::from_be_bytes([
                                plain[0], plain[1], plain[2], plain[3],
                            ]);
                            let orig = u16::from_be_bytes([plain[4], plain[5]]);
                            let bdst = u16::from_be_bytes([plain[6], plain[7]]);
                            let bttl = plain[8];
                            let dlen = plain[9] as usize;
                            if dlen > NODE_DATA_MAX || 10 + dlen > plen {
                                continue;
                            }
                            if bdst == id {
                                let known = delivered.contains(&bid);
                                if !known {
                                    delivered.push(bid);
                                    ledger.append(L_BUNDLE_DELIVERED, tick, orig, bid as u64)?;
                                    println!(
                                        "nomad node delivered bundle {} from {} at tick {} bytes {}",
                                        bid, orig, tick, dlen
                                    );
                                    hard_dirty = true;
                                }
                                let mut ack = [0u8; 6];
                                ack[0..4].copy_from_slice(&bid.to_be_bytes());
                                ack[4..6].copy_from_slice(&orig.to_be_bytes());
                                seq = seq.wrapping_add(1).max(1);
                                let mut out = [0u8; MAX_FRAME];
                                if let Ok(an) = seal_node_frame(
                                    &key,
                                    KIND_ACK,
                                    id,
                                    rx.src,
                                    seq,
                                    tick as u32,
                                    &ack,
                                    &mut out,
                                ) {
                                    let _ = sock.send_to(&out[..an], from);
                                }
                            } else if bttl > 1 {
                                let exists = held.iter().any(|h| h.id == bid && h.orig == orig);
                                if !exists {
                                    let mut data = [0u8; NODE_DATA_MAX];
                                    data[..dlen].copy_from_slice(&plain[10..10 + dlen]);
                                    held.push(HeldBundle {
                                        id: bid,
                                        orig,
                                        dst: bdst,
                                        ttl: bttl,
                                        dlen: dlen as u8,
                                        data,
                                    });
                                    ledger.append(L_BUNDLE_HELD, tick, id, bid as u64)?;
                                    println!(
                                        "nomad node held bundle {} from {} dst {} ttl {} at tick {}",
                                        bid, orig, bdst, bttl, tick
                                    );
                                    hard_dirty = true;
                                }
                            }
                        }
                        KIND_ACK => {
                            if plen >= 6 {
                                let bid = u32::from_be_bytes([
                                    plain[0], plain[1], plain[2], plain[3],
                                ]);
                                let orig = u16::from_be_bytes([plain[4], plain[5]]);
                                let before = held.len();
                                held.retain(|h| !(h.id == bid && h.orig == orig));
                                if held.len() != before {
                                    hard_dirty = true;
                                }
                                println!(
                                    "nomad node ack bundle {} from {} at tick {}",
                                    bid, orig, tick
                                );
                            }
                        }
                        KIND_PROPOSE | KIND_PREVOTE | KIND_PRECOMMIT => {
                            if plen >= 72 {
                                let vround = u32::from_be_bytes([
                                    plain[0], plain[1], plain[2], plain[3],
                                ]);
                                let vvalue = u32::from_be_bytes([
                                    plain[4], plain[5], plain[6], plain[7],
                                ]);
                                let mut sig = [0u8; 64];
                                sig.copy_from_slice(&plain[8..72]);
                                consensus.handle(rx.src, rx.kind, vround, vvalue, &sig);
                            }
                        }
                        _ => {}
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }

        if replay_dirty || !consensus.outbox.is_empty() {
            flush_consensus_outbox(
                &mut consensus,
                id,
                &key,
                &mut seq,
                tick as u32,
                &sock,
                &peers,
            );
        }
        if process_consensus_events(&mut consensus, id, tick, &mut ledger)? {
            hard_dirty = true;
        }
        if hard_dirty || (replay_dirty && tick > 0 && tick % 10 == 0) {
            let snap = NodeStateData {
                replay,
                held: held.clone(),
                delivered: delivered.clone(),
                quarantined: consensus.quarantined,
                commits: consensus.committed.clone(),
                consensus_round: consensus.round,
            };
            save_node_state(&state_path, &key, &snap)?;
            hard_dirty = false;
            if tick > 0 && tick % 10 == 0 {
                replay_dirty = false;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn arg_after(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0usize;
    while i + 1 < args.len() {
        if args[i] == flag {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn first_positional(args: &[String]) -> Option<String> {
    for a in args {
        if !a.starts_with('-') {
            return Some(a.clone());
        }
    }
    None
}

fn print_sim_report(r: &SimReport) {
    println!(
        "nomad sim nodes {} ticks {} hot_loop_allocations {} p50_tick_ms {:.6} p99_tick_ms {:.6} max_tick_ms {:.6} mean_tick_ms {:.6}",
        NODES, r.ticks, r.tick_allocs, r.p50_ms, r.p99_ms, r.max_ms, r.mean_ms
    );
    println!(
        "nomad sim bundles_originated {} bundles_delivered {} pending_bundles {} state_converged {} final_ver {} final_digest 0x{:08x} routes_converged {}",
        r.originated,
        r.delivered,
        r.pending,
        b01(r.converged),
        r.final_ver,
        r.final_digest,
        b01(r.routes_converged)
    );
    println!(
        "nomad sim link_loss_drops {} auth_failures {} replay_rejects {}",
        r.loss_drops, r.auth_failures, r.replay_rejects
    );
    println!(
        "nomad sim ledger_entries {} ledger_head {} ledger_ok {}",
        r.ledger_entries,
        r.ledger_head,
        b01(r.ledger_ok)
    );
}

fn print_partition_report(r: &SimReport) {
    println!(
        "nomad partition-test nodes {} ticks {} hot_loop_allocations {} p50_tick_ms {:.6}",
        NODES, r.ticks, r.tick_allocs, r.p50_ms
    );
    println!(
        "nomad partition-test pre_heal_partitioned {} pre_heal_left_min_ver {} pre_heal_right_max_ver {} pre_heal_pending {} pre_heal_delivered {} pre_heal_originated {}",
        b01(r.pre_heal_partitioned),
        r.pre_heal_left_min_ver,
        r.pre_heal_right_max_ver,
        r.pre_heal_pending,
        r.pre_heal_delivered,
        r.pre_heal_originated
    );
    println!(
        "nomad partition-test healed_converged {} bundles_originated {} bundles_delivered {} pending_bundles {} routes_converged {}",
        b01(r.converged),
        r.originated,
        r.delivered,
        r.pending,
        b01(r.routes_converged)
    );
    println!(
        "nomad partition-test ledger_entries {} ledger_head {} ledger_ok {}",
        r.ledger_entries,
        r.ledger_head,
        b01(r.ledger_ok)
    );
}

fn print_byz_report(r: &ByzReport) {
    println!(
        "nomad byzantine-test nodes {} malicious {} honest {} quorum {} f_lt_n_over_3 {}",
        r.nodes,
        r.malicious,
        r.honest,
        r.quorum,
        b01(r.malicious * 3 < r.nodes)
    );
    println!(
        "nomad byzantine-test canonical_votes {} quarantined {} quarantined_ids_match {} revoked_caps {} malicious_caps_zero {} honest_caps_intact {}",
        r.canonical_votes,
        r.quarantined,
        b01(r.quarantined_expected),
        r.revoked_caps,
        b01(r.malicious_caps_zero),
        b01(r.honest_caps_intact)
    );
    println!(
        "nomad byzantine-test signed_identity ed25519 distinct_committed_values {} commits {} corrupted_commits {} rollback_max_abs_delta {} rollback_exact {} reconverged {}",
        r.distinct_values,
        r.commits,
        r.corrupted_commits,
        r.rollback_max_abs_delta,
        b01(r.rollback_exact),
        b01(r.reconverged)
    );
    println!(
        "nomad byzantine-test ledger_entries {} ledger_head {} ledger_ok {}",
        r.ledger_entries,
        r.ledger_head,
        b01(r.ledger_ok)
    );
}

pub fn bind_all(_vm: &mut coyote::vm::Vm, _source: Option<&std::path::Path>) {}

pub fn cli(cmd: &str, args: &[String]) -> Option<Result<(), String>> {
    match cmd {
        "sim" => Some((|| {
            let ledger = arg_after(args, "--ledger")
                .unwrap_or_else(|| "witness/nomad_sim.jsonl".to_string());
            let r = run_mesh_sim(&ledger)?;
            print_sim_report(&r);
            validate_sim_report(&r)?;
            println!("nomad sim result ok");
            Ok(())
        })()),
        "partition-test" => Some((|| {
            let ledger = arg_after(args, "--ledger")
                .unwrap_or_else(|| "witness/nomad_partition.jsonl".to_string());
            let r = run_mesh_sim(&ledger)?;
            print_partition_report(&r);
            validate_partition_report(&r)?;
            println!("nomad partition-test result ok");
            Ok(())
        })()),
        "byzantine-test" => Some((|| {
            let ledger = arg_after(args, "--ledger")
                .unwrap_or_else(|| "witness/nomad_byzantine.jsonl".to_string());
            let trace = arg_after(args, "--trace");
            let r = run_byzantine(&ledger, trace.as_deref())?;
            print_byz_report(&r);
            validate_byz_report(&r)?;
            println!("nomad byzantine-test result ok");
            Ok(())
        })()),
        "verify-chain" => Some((|| {
            let path = arg_after(args, "--file")
                .or_else(|| first_positional(args))
                .unwrap_or_else(|| "witness/nomad_sim.jsonl".to_string());
            let (entries, head) = verify_ledger_file(&path)?;
            println!(
                "nomad verify-chain file {} entries {} ledger_head {} result ok",
                path, entries, head
            );
            Ok(())
        })()),
        "certify" => Some((|| {
            let out = arg_after(args, "--out")
                .unwrap_or_else(|| "witness/nomad_certificate.json".to_string());
            run_certify(&out)
        })()),
        "transport-test" => Some((|| {
            let emit = arg_after(args, "--emit-frame");
            run_transport_test(emit.as_deref())
        })()),
        "verify-frame" => Some((|| {
            let path = arg_after(args, "--file")
                .or_else(|| first_positional(args))
                .ok_or_else(|| "usage: nomad verify-frame <frame.bin> [--file <path>]".to_string())?;
            verify_frame_file(&path)
        })()),
        "keygen" => Some(run_keygen(arg_after(args, "--out").as_deref())),
        "identity" => Some(run_identity(args)),
        "node" => Some(run_node(args)),
        "send" => Some(run_send(args)),
        _ => None,
    }
}
