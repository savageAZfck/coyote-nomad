#!/usr/bin/env bash
# prove_nomad.sh — fail-closed end-to-end verification for coyote-nomad.
#
# Zero Python. Every positive check asserts measured receipts; every
# negative check must exit non-zero. Any unexpected success aborts.
set -euo pipefail

export NOMAD_MESH_KEY='nomad-test-key-32-bytes-minimum!!'

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
COYOTE="${COYOTE:-$ROOT/bin/nomad}"
if [ ! -x "$COYOTE" ]; then
    echo "FAIL: missing executable $COYOTE (run make build)" >&2
    exit 1
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/nomad_prove.XXXXXX")"
MESH_PID=""
PCC_PID=""
NODE0_PID=""
NODE1_PID=""
cleanup() {
    if [ -n "$MESH_PID" ]; then kill "$MESH_PID" 2>/dev/null || true; fi
    if [ -n "$PCC_PID" ]; then kill "$PCC_PID" 2>/dev/null || true; fi
    if [ -n "$NODE0_PID" ]; then kill "$NODE0_PID" 2>/dev/null || true; fi
    if [ -n "$NODE1_PID" ]; then kill "$NODE1_PID" 2>/dev/null || true; fi
    if [ -f "$TMP/byz_node_pids" ]; then
        while read -r p; do kill "$p" 2>/dev/null || true; done < "$TMP/byz_node_pids"
    fi
    rm -rf "$TMP"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

assert_has() {
    local file="$1" pat="$2"
    grep -qE -- "$pat" "$file" || {
        echo "FAIL: pattern not found in $file: $pat" >&2
        cat "$file" >&2
        exit 1
    }
}

assert_has_fixed() {
    local file="$1" pat="$2"
    grep -qF -- "$pat" "$file" || {
        echo "FAIL: literal not found in $file: $pat" >&2
        cat "$file" >&2
        exit 1
    }
}

expect_fail() {
    local desc="$1"; shift
    if "$@" >"$TMP/negative.log" 2>&1; then
        echo "FAIL: expected non-zero exit for: $desc" >&2
        cat "$TMP/negative.log" >&2
        exit 1
    fi
    echo "  ✓ negative rejected (non-zero): $desc"
}

now_ms() {
    perl -MTime::HiRes=time -e 'printf "%.0f\n", time * 1000'
}

assert_p50_lt_half_ms() {
    local file="$1" p50
    p50="$(awk '/hot_loop_allocations/ { for (i=1; i<=NF; i++) if ($i=="p50_tick_ms") { print $(i+1); exit } }' "$file")"
    [ -n "$p50" ] || fail "p50_tick_ms not found in $file"
    awk -v x="$p50" 'BEGIN { if (x + 0 >= 0.5) exit 1 }' || fail "p50 tick latency $p50 ms >= 0.5 ms"
    echo "  ✓ p50 tick latency $p50 ms < 0.5 ms"
}

field_of() {
    local file="$1" key="$2"
    awk -v k="$key" '{ for (i=1; i<=NF; i++) if ($i==k) { print $(i+1); exit } }' "$file"
}

echo "== 1. zero-allocation UDP/raw-frame transport + fail-closed frame checks =="
"$COYOTE" transport-test --emit-frame "$TMP/frame.bin" > "$TMP/transport.log" 2>&1 || fail "transport-test"
cat "$TMP/transport.log"
assert_has "$TMP/transport.log" "valid_accepted 1 crc_rejected 1 hmac_rejected 1 wrong_key_rejected 1 replay_rejected 2 udp_roundtrip 1 udp_replay_rejected 1 udp_tamper_rejected 1 result ok"
"$COYOTE" verify-frame "$TMP/frame.bin" > "$TMP/frame_ok.log" 2>&1 || fail "verify valid frame"
assert_has "$TMP/frame_ok.log" "result ok"
perl -e 'my ($in,$out,$off)=@ARGV; open my $f,"<:raw",$in or die $!; local $/; my $d=<$f>; substr($d,$off,1)=chr(ord(substr($d,$off,1))^1); open my $o,">:raw",$out or die $!; print $o $d;' "$TMP/frame.bin" "$TMP/frame_bad_crc.bin" 22
expect_fail "tampered frame payload (CRC mismatch)" "$COYOTE" verify-frame "$TMP/frame_bad_crc.bin"
perl -e 'my ($in,$out)=@ARGV; open my $f,"<:raw",$in or die $!; local $/; my $d=<$f>; substr($d,-1,1)=chr(ord(substr($d,-1,1))^1); open my $o,">:raw",$out or die $!; print $o $d;' "$TMP/frame.bin" "$TMP/frame_bad_mac.bin"
expect_fail "tampered frame MAC (HMAC mismatch)" "$COYOTE" verify-frame "$TMP/frame_bad_mac.bin"

echo "== 2. 32-node dynamic partition/heal mesh simulation =="
"$COYOTE" sim --ledger "$TMP/sim.jsonl" > "$TMP/sim.log" 2>&1 || { cat "$TMP/sim.log" >&2; fail "nomad sim"; }
cat "$TMP/sim.log"
assert_has "$TMP/sim.log" "nodes 32 ticks 2400 hot_loop_allocations 0 "
assert_has "$TMP/sim.log" "state_converged 1 "
assert_has "$TMP/sim.log" "routes_converged 1"
assert_has "$TMP/sim.log" "ledger_ok 1"
assert_has "$TMP/sim.log" "nomad sim result ok"
assert_p50_lt_half_ms "$TMP/sim.log"
SIM_ORIG="$(field_of "$TMP/sim.log" bundles_originated)"
SIM_DELIV="$(field_of "$TMP/sim.log" bundles_delivered)"
[ "$SIM_ORIG" -gt 0 ] || fail "no bundles originated"
[ "$SIM_ORIG" -eq "$SIM_DELIV" ] || fail "bundles originated $SIM_ORIG != delivered $SIM_DELIV"
[ "$(field_of "$TMP/sim.log" pending_bundles)" = "0" ] || fail "pending bundles at end"
echo "  ✓ delay-tolerant bundles delivered $SIM_DELIV/$SIM_ORIG, state reconverged"
"$COYOTE" verify-chain --file "$TMP/sim.jsonl" > "$TMP/verify_sim.log" 2>&1 || fail "verify-chain sim"
assert_has "$TMP/verify_sim.log" "result ok"
cp "$TMP/sim.jsonl" "$TMP/sim_tampered.jsonl"
perl -pi -e 'if ($. == 1) { s/"tick":\d+/"tick":999999/ }' "$TMP/sim_tampered.jsonl"
expect_fail "tampered witness ledger entry" "$COYOTE" verify-chain --file "$TMP/sim_tampered.jsonl"

echo "== 3. partition/heal delay-tolerant test =="
"$COYOTE" partition-test --ledger "$TMP/partition.jsonl" > "$TMP/partition.log" 2>&1 || { cat "$TMP/partition.log" >&2; fail "partition-test"; }
cat "$TMP/partition.log"
assert_has "$TMP/partition.log" "hot_loop_allocations 0 "
assert_has "$TMP/partition.log" "pre_heal_partitioned 1 pre_heal_left_min_ver 2 pre_heal_right_max_ver 1 "
assert_has "$TMP/partition.log" "healed_converged 1 "
assert_has "$TMP/partition.log" "pending_bundles 0 routes_converged 1"
assert_has "$TMP/partition.log" "ledger_ok 1"
assert_has "$TMP/partition.log" "nomad partition-test result ok"
assert_p50_lt_half_ms "$TMP/partition.log"
PRE_PEND="$(field_of "$TMP/partition.log" pre_heal_pending)"
PRE_ORIG="$(field_of "$TMP/partition.log" pre_heal_originated)"
PRE_DELIV="$(field_of "$TMP/partition.log" pre_heal_delivered)"
[ "$PRE_PEND" -gt 0 ] || fail "no bundles held before heal"
[ "$PRE_DELIV" -lt "$PRE_ORIG" ] || fail "cross-partition bundle delivered before heal"
PART_ORIG="$(field_of "$TMP/partition.log" bundles_originated)"
PART_DELIV="$(field_of "$TMP/partition.log" bundles_delivered)"
[ "$PART_ORIG" -eq "$PART_DELIV" ] || fail "partition bundles $PART_DELIV/$PART_ORIG"
echo "  ✓ held $PRE_PEND bundles across partition ($PRE_DELIV/$PRE_ORIG delivered before heal), all $PART_DELIV/$PART_ORIG after heal"
"$COYOTE" verify-chain --file "$TMP/partition.jsonl" > "$TMP/verify_part.log" 2>&1 || fail "verify-chain partition"
assert_has "$TMP/verify_part.log" "result ok"
grep -q '"kind":"partition_heal"' "$TMP/partition.jsonl" || fail "partition ledger missing partition_heal"
grep -q '"kind":"task_handoff"' "$TMP/partition.jsonl" || fail "partition ledger missing task_handoff"

echo "== 4. Byzantine quorum: 10 of 32 malicious quarantined, 0 corrupted commits =="
"$COYOTE" byzantine-test --ledger "$TMP/byz.jsonl" --trace "$TMP/consensus_trace.jsonl" > "$TMP/byz.log" 2>&1 || { cat "$TMP/byz.log" >&2; fail "byzantine-test"; }
cat "$TMP/byz.log"
assert_has "$TMP/byz.log" "nodes 32 malicious 10 honest 22 quorum 22 f_lt_n_over_3 1"
assert_has "$TMP/byz.log" "signed_identity ed25519 distinct_committed_values 5 commits 5 corrupted_commits 0"
assert_has "$TMP/byz.log" "canonical_votes 22 quarantined 10 quarantined_ids_match 1 revoked_caps 10 malicious_caps_zero 1 honest_caps_intact 1"
assert_has "$TMP/byz.log" "commits 5 corrupted_commits 0 rollback_max_abs_delta 0 rollback_exact 1 reconverged 1"
assert_has "$TMP/byz.log" "ledger_ok 1"
assert_has "$TMP/byz.log" "nomad byzantine-test result ok"
"$COYOTE" verify-chain --file "$TMP/byz.jsonl" > "$TMP/verify_byz.log" 2>&1 || fail "verify-chain byzantine"
assert_has "$TMP/verify_byz.log" "result ok"
[ "$(grep -c '"kind":"byzantine_quarantine"' "$TMP/byz.jsonl")" -eq 10 ] || fail "expected 10 quarantine ledger entries"
[ "$(grep -c '"kind":"capability_revoke"' "$TMP/byz.jsonl")" -eq 10 ] || fail "expected 10 capability_revoke ledger entries"
[ "$(grep -c '"kind":"uncall_rollback"' "$TMP/byz.jsonl")" -eq 1 ] || fail "expected 1 uncall_rollback ledger entry"
[ "$(grep -c '"kind":"task_handoff"' "$TMP/byz.jsonl")" -ge 5 ] || fail "expected task_handoff entries"
[ "$(grep -c '"kind":"partition_heal"' "$TMP/byz.jsonl")" -ge 1 ] || fail "expected partition_heal entry"
echo "  ✓ witness ledger records 10 quarantines, 10 cap revocations, rollback, task handoffs"

echo "== 5. consensus kernel + multiparty session types + witness conformance =="
"$COYOTE" run src/consensus.cy --cpu -o "$TMP/build_consensus" > "$TMP/consensus.log" 2>&1 || { cat "$TMP/consensus.log" >&2; fail "run consensus.cy"; }
assert_has "$TMP/consensus.log" "consensus nodes 32 malicious 10 honest 22"
assert_has "$TMP/consensus.log" "consensus quarantined 10 corrupted_commits 0"
assert_has "$TMP/consensus.log" "consensus result 1"
"$COYOTE" conform src/consensus.cy specs/nomad.cyproto > "$TMP/conform.log" 2>&1 || { cat "$TMP/conform.log" >&2; fail "conform good"; }
assert_has "$TMP/conform.log" "conformant — 8 witness events matched the protocol"
expect_fail "witness protocol violation (bad order)" "$COYOTE" conform src/consensus.cy specs/nomad_bad.cyproto
"$COYOTE" sessions specs/nomad.mps --trace specs/nomad_trace.jsonl > "$TMP/sessions.log" 2>&1 || { cat "$TMP/sessions.log" >&2; fail "sessions good"; }
assert_has "$TMP/sessions.log" "well-formed, projectable"
expect_fail "session-type violation (unprojectable choice)" "$COYOTE" sessions specs/nomad_bad.mps
expect_fail "fleet trace off session type" "$COYOTE" sessions specs/nomad.mps --trace specs/nomad_bad_trace.jsonl
# the runtime consensus run emits the trace checked by the formal session type
"$COYOTE" sessions specs/nomad_consensus.mps --trace "$TMP/consensus_trace.jsonl" > "$TMP/sessions_runtime.log" 2>&1 || { cat "$TMP/sessions_runtime.log" >&2; fail "runtime consensus session-type check"; }
assert_has "$TMP/sessions_runtime.log" "trace 8 messages"
assert_has "$TMP/sessions_runtime.log" "pass — well-formed, projectable"
perl -e 'open my $f,"<",$ARGV[0] or die $!; my @l=<$f>; print @l[0,1,4,5,2,3,6,7];' "$TMP/consensus_trace.jsonl" > "$TMP/consensus_trace_bad.jsonl"
expect_fail "runtime consensus trace off protocol (precommit before prevote)" "$COYOTE" sessions specs/nomad_consensus.mps --trace "$TMP/consensus_trace_bad.jsonl"
"$COYOTE" run src/mesh_os.cy --cpu -o "$TMP/build_mesh_os" > "$TMP/mesh_os.log" 2>&1 || { cat "$TMP/mesh_os.log" >&2; fail "run mesh_os.cy"; }
assert_has "$TMP/mesh_os.log" "mesh_os nodes 32 partition_ticks 6 heal_tick 10"
assert_has "$TMP/mesh_os.log" "mesh_os delivered 32 converged 1"
echo "  ✓ consensus.cy + mesh_os.cy run; sessions/conform reject protocol violations"

echo "== 6. reversible fleet state: revcheck, rev_emit, therm, all-input prove =="
"$COYOTE" revcheck src/fleet_state.cy > "$TMP/revcheck_fleet.log" 2>&1 || fail "revcheck fleet_state"
assert_has_fixed "$TMP/revcheck_fleet.log" "max|Δ| 0.000000"
"$COYOTE" rev_emit src/fleet_state.cy --json > "$TMP/rev_emit_fleet.json" 2>/dev/null || fail "rev_emit fleet_state"
assert_has "$TMP/rev_emit_fleet.json" '"verdict": "pass"'
assert_has "$TMP/rev_emit_fleet.json" '"garbage_bits_max": 0'
! grep -Eq '"garbage_bits_max": [1-9]' "$TMP/rev_emit_fleet.json" || fail "fleet_state netlist has garbage bits"
FLEET_GATES="$(grep -m1 -E '"gates":' "$TMP/rev_emit_fleet.json" | tr -dc '0-9')"
[ -n "$FLEET_GATES" ] && [ "$FLEET_GATES" -gt 0 ] || fail "fleet_state gate count missing"
"$COYOTE" therm src/fleet_state.cy > "$TMP/therm_fleet.log" 2>&1 || fail "therm fleet_state"
assert_has "$TMP/therm_fleet.log" "garbage 0 bits"
assert_has "$TMP/therm_fleet.log" "pass"
T0="$(now_ms)"
"$COYOTE" prove src/fleet_state.cy > "$TMP/prove_fleet.log" 2>&1 || { cat "$TMP/prove_fleet.log" >&2; fail "prove fleet_state"; }
T1="$(now_ms)"
FLEET_MS=$((T1 - T0))
assert_has "$TMP/prove_fleet.log" "pass — machine-checked for all inputs"
[ "$FLEET_MS" -lt 15000 ] || fail "fleet_state all-input prove took ${FLEET_MS} ms (>= 15 s)"
echo "  ✓ revcheck max|Δ|=0; rev_emit $FLEET_GATES gates, 0 garbage bits; prove all inputs in ${FLEET_MS} ms < 15000 ms"
"$COYOTE" run src/fleet_state.cy --cpu -o "$TMP/build_fleet" > "$TMP/fleet_run.log" 2>&1 || fail "run fleet_state.cy"
assert_has "$TMP/fleet_run.log" "fleet_state rollback_max_abs_delta 0 exact 1"

echo "== 7. blind mission routing: enc_rev + noninterference + differential privacy =="
"$COYOTE" revcheck src/blind_route.cy > "$TMP/revcheck_blind.log" 2>&1 || fail "revcheck blind_route"
assert_has_fixed "$TMP/revcheck_blind.log" "max|Δ| 0.000000"
"$COYOTE" rev_emit src/blind_route.cy --json > "$TMP/rev_emit_blind.json" 2>/dev/null || fail "rev_emit blind_route"
assert_has "$TMP/rev_emit_blind.json" '"verdict": "pass"'
assert_has "$TMP/rev_emit_blind.json" '"garbage_bits_max": 0'
! grep -Eq '"garbage_bits_max": [1-9]' "$TMP/rev_emit_blind.json" || fail "blind_route netlist has garbage bits"
BLIND_GATES="$(grep -m1 -E '"gates":' "$TMP/rev_emit_blind.json" | tr -dc '0-9')"
[ -n "$BLIND_GATES" ] && [ "$BLIND_GATES" -gt 0 ] || fail "blind_route gate count missing"
"$COYOTE" therm src/blind_route.cy > "$TMP/therm_blind.log" 2>&1 || fail "therm blind_route"
assert_has "$TMP/therm_blind.log" "garbage 0 bits"
T0="$(now_ms)"
"$COYOTE" prove src/blind_route.cy > "$TMP/prove_blind.log" 2>&1 || { cat "$TMP/prove_blind.log" >&2; fail "prove blind_route"; }
T1="$(now_ms)"
BLIND_MS=$((T1 - T0))
assert_has "$TMP/prove_blind.log" "pass — machine-checked for all inputs"
[ "$BLIND_MS" -lt 15000 ] || fail "blind_route all-input prove took ${BLIND_MS} ms (>= 15 s)"
"$COYOTE" enc_rev src/blind_route.cy --json > "$TMP/enc_rev.json" 2>/dev/null || { cat "$TMP/enc_rev.json" >&2; fail "enc_rev blind_route"; }
assert_has_fixed "$TMP/enc_rev.json" '"faithful":true'
assert_has_fixed "$TMP/enc_rev.json" '"inverse_labels":true'
assert_has_fixed "$TMP/enc_rev.json" '"valid_label_collisions":0'
assert_has_fixed "$TMP/enc_rev.json" '"verdict":"pass"'
"$COYOTE" flow src/blind_route.cy > "$TMP/flow_blind.log" 2>&1 || { cat "$TMP/flow_blind.log" >&2; fail "flow blind_route"; }
assert_has "$TMP/flow_blind.log" "pass — internals are noninterfering"
assert_has "$TMP/flow_blind.log" "releases: infer_route"
"$COYOTE" dp src/blind_route.cy > "$TMP/dp_blind.log" 2>&1 || { cat "$TMP/dp_blind.log" >&2; fail "dp blind_route"; }
assert_has "$TMP/dp_blind.log" "composed ε=1.500000"
assert_has "$TMP/dp_blind.log" "pass — the serving schedule is within the declared privacy budget"
"$COYOTE" run src/blind_route.cy --cpu -o "$TMP/build_blind" > "$TMP/blind_run.log" 2>&1 || fail "run blind_route.cy"
assert_has "$TMP/blind_run.log" "blind_route target 777 roundtrip 1"
# negative flow: remove the declassification release
sed '/@declassify infer_route/d' src/blind_route.cy > "$TMP/blind_leak.cy"
expect_fail "noninterference leak (secret reaches public channel)" "$COYOTE" flow "$TMP/blind_leak.cy"
# negative dp: shrink the declared budget below the composed epsilon=1.5
sed 's/@dp budget epsilon=2.0/@dp budget epsilon=1.0/' src/blind_route.cy > "$TMP/blind_dp_over.cy"
expect_fail "differential-privacy budget overrun" "$COYOTE" dp "$TMP/blind_dp_over.cy"
echo "  ✓ revcheck max|Δ|=0; rev_emit $BLIND_GATES gates, 0 garbage; prove ${BLIND_MS} ms; enc_rev faithful, 0 label collisions; flow+dp pass"

echo "== 8. ANE/Metal silicon parity and mesh/PCC offload =="
"$COYOTE" oracle src/offload.cy --json > "$TMP/oracle.json" 2> "$TMP/oracle.err" || { cat "$TMP/oracle.json" "$TMP/oracle.err" >&2; fail "ANE/Metal oracle parity"; }
cat "$TMP/oracle.json"
assert_has_fixed "$TMP/oracle.json" '"verdict":"pass"'
assert_has_fixed "$TMP/oracle.json" '"ane_return":"0"'
assert_has_fixed "$TMP/oracle.json" '"cpu_return":"0"'
"$COYOTE" run src/offload.cy -o "$TMP/build_offload" > "$TMP/offload_run.log" 2>&1 || { cat "$TMP/offload_run.log" >&2; fail "run offload.cy"; }
assert_has "$TMP/offload_run.log" "ane argmax [0-9]+"
assert_has "$TMP/offload_run.log" "gpu argmax [0-9]+"
"$COYOTE" flow src/offload.cy > "$TMP/flow_offload.log" 2>&1 || fail "flow offload.cy"
assert_has "$TMP/flow_offload.log" "pass"

export COYOTE_MESH_KEY='nomad-test-key-32-bytes-minimum!!'
export COYOTE_MESH_ENC=1
export COYOTE_MESH_HOST='127.0.0.1:19755'
export COYOTE_PCC_HOST='127.0.0.1:19722'
"$COYOTE" meshnode --listen "$COYOTE_MESH_HOST" > "$TMP/meshnode.log" 2>&1 &
MESH_PID=$!
"$COYOTE" pccnode --listen "$COYOTE_PCC_HOST" > "$TMP/pccnode.log" 2>&1 &
PCC_PID=$!
for _ in $(seq 1 50); do
    if grep -q "listening" "$TMP/meshnode.log" 2>/dev/null && grep -q "listening" "$TMP/pccnode.log" 2>/dev/null; then
        break
    fi
    sleep 0.1
done
grep -q "listening" "$TMP/meshnode.log" || fail "meshnode did not start"
grep -q "listening" "$TMP/pccnode.log" || fail "pccnode did not start"
"$ROOT/bin/nomad-se" status > "$TMP/se_status.json" 2>"$TMP/se_status.err" || { cat "$TMP/se_status.err" >&2; fail "nomad-se status"; }
assert_has_fixed "$TMP/se_status.json" '"secure_enclave":true'
assert_has_fixed "$TMP/se_status.json" '"key_present":true'
"$ROOT/bin/nomad-se" attest "pcc-attest:selftest" > "$TMP/se_att.json" 2>"$TMP/se_att.err" || { cat "$TMP/se_att.err" >&2; fail "nomad-se attest"; }
assert_has_fixed "$TMP/se_att.json" '"attestation_class":"secure-enclave-p256"'
assert_has_fixed "$TMP/se_att.json" '"platform":"apple-secure-enclave"'
SE_PUB="$(perl -ne 'print $1 if /"public_key":"([^"]+)"/' "$TMP/se_att.json")"
SE_SIG="$(perl -ne 'print $1 if /"sig":"([^"]+)"/' "$TMP/se_att.json")"
[ -n "$SE_PUB" ] && [ -n "$SE_SIG" ] || fail "SE attestation missing public key or signature"
"$ROOT/bin/nomad-se" verify "pcc-attest:selftest" "$SE_PUB" "$SE_SIG" > "$TMP/se_verify.log" 2>&1 || { cat "$TMP/se_verify.log" >&2; fail "SE signature verify"; }
assert_has "$TMP/se_verify.log" '"verify":"ok"'
expect_fail "tampered Secure Enclave attestation message" "$ROOT/bin/nomad-se" verify "pcc-attest:selftest-tampered" "$SE_PUB" "$SE_SIG"
echo "  ✓ Secure Enclave P-256 key present; hardware signature verifies and tampered message is rejected"

"$COYOTE" run src/offload_sites.cy -o "$TMP/build_sites" > "$TMP/sites_run.log" 2>&1 || { cat "$TMP/sites_run.log" >&2; fail "run offload_sites.cy"; }
cat "$TMP/sites_run.log"
assert_has "$TMP/sites_run.log" "pcc: attested"
assert_has "$TMP/sites_run.log" "✓ offload_route — mesh site"
assert_has "$TMP/sites_run.log" "✓ attested_plan — pcc site"
assert_has "$TMP/sites_run.log" "✓ sealed_plan — pcc site"
assert_has "$TMP/sites_run.log" "mesh argmax [0-9]+"
assert_has "$TMP/sites_run.log" "pcc argmax [0-9]+"
assert_has "$TMP/sites_run.log" "pcc_enc argmax [0-9]+"
assert_has "$TMP/sites_run.log" "organism returned 0"
grep -q '"tag":"mesh-exec"' "$TMP/build_sites/witness.jsonl" || fail "remote mesh witness missing from chain"
grep -q '"tag":"pcc-exec"' "$TMP/build_sites/witness.jsonl" || fail "remote pcc witness missing from chain"
"$COYOTE" flow src/offload_sites.cy > "$TMP/flow_sites.log" 2>&1 || fail "flow offload_sites.cy"
assert_has "$TMP/flow_sites.log" "pass"
"$COYOTE" caps src/offload_sites.cy --allow=mesh,pcc > "$TMP/caps_allow.log" 2>&1 || fail "caps allowed mesh,pcc"
assert_has "$TMP/caps_allow.log" "total: 2 distinct capabilities"
expect_fail "unauthorized capability (pcc denied by policy)" "$COYOTE" caps src/offload_sites.cy --deny=pcc
expect_fail "unauthorized capability (--pure denied)" "$COYOTE" caps src/offload_sites.cy --pure
kill "$MESH_PID" "$PCC_PID" 2>/dev/null || true
wait "$MESH_PID" "$PCC_PID" 2>/dev/null || true
MESH_PID=""; PCC_PID=""
echo "  ✓ ANE/Metal parity pass; mesh + attested PCC + ciphertext PCC offload witness chain includes remote nodes; capability policy fail-closed"

echo "== 9. offline certificate =="
"$COYOTE" certify --out "$ROOT/witness/nomad_certificate.json" > "$TMP/certify.log" 2>&1 || { cat "$TMP/certify.log" >&2; fail "nomad certify"; }
cat "$TMP/certify.log"
assert_has "$TMP/certify.log" "hot_loop_allocations 0"
assert_has "$TMP/certify.log" "byzantine_quarantined 10 corrupted_commits 0 rollback_max_abs_delta 0"
assert_has "$TMP/certify.log" "result ok"
grep -q '"ok": true' "$ROOT/witness/nomad_certificate.json" || fail "certificate ok not true"
[ -s "$ROOT/witness/nomad_certificate.json" ] || fail "certificate missing"

echo "== 10. deployable multi-process UDP nodes: keys, per-node identities, encrypted frames, persistent relay state, store-and-forward =="
"$COYOTE" keygen --out "$TMP/node_key.hex" > "$TMP/keygen.log" 2>&1 || { cat "$TMP/keygen.log" >&2; fail "keygen"; }
assert_has "$TMP/keygen.log" "mode 0600 result ok"
[ "$(stat -f '%Lp' "$TMP/node_key.hex")" = "600" ] || fail "key file mode is not 0600"
"$COYOTE" keygen --out "$TMP/wrong_key.hex" > "$TMP/keygen2.log" 2>&1 || fail "keygen wrong key"
"$COYOTE" keygen > "$TMP/keygen_stdout.log" 2>&1 || fail "keygen stdout"
[ "$(tr -d '\n' < "$TMP/keygen_stdout.log" | wc -c | tr -d ' ')" -eq 64 ] || fail "keygen stdout is not one 64-char hex key"
expect_fail "missing mesh key (fail closed, no built-in default)" env -u NOMAD_MESH_KEY -u NOMAD_MESH_KEY_FILE "$COYOTE" transport-test

# per-node Ed25519 identities: one seed per node, shared public-key table
mkdir -p "$TMP/ids"
: > "$TMP/ids/pubkeys.txt"
for i in $(seq 0 31); do
    "$COYOTE" identity --id "$i" --out "$TMP/ids/node$i.hex" > "$TMP/ids/gen$i.log" 2>&1 || { cat "$TMP/ids/gen$i.log" >&2; fail "identity $i"; }
    PUB="$(perl -ne 'print $1 if /pubkey ([0-9a-f]{64})/' "$TMP/ids/gen$i.log")"
    [ -n "$PUB" ] || fail "identity $i missing pubkey"
    [ "$(stat -f '%Lp' "$TMP/ids/node$i.hex")" = "600" ] || fail "identity $i mode is not 0600"
    echo "$i $PUB" >> "$TMP/ids/pubkeys.txt"
done
expect_fail "node without per-node identity fails closed" "$COYOTE" node --id 0 --listen 127.0.0.1:19899 --peers 1@127.0.0.1:19898 --ledger "$TMP/no_identity.jsonl"
expect_fail "node with an identity for another node id" "$COYOTE" node --id 0 --listen 127.0.0.1:19899 --peers 1@127.0.0.1:19898 --ledger "$TMP/wrong_identity.jsonl" --identity "$TMP/ids/node1.hex" --pubkeys "$TMP/ids/pubkeys.txt"
echo "  ✓ 32 Ed25519 identities generated (mode 0600); missing or mismatched node identity fails closed"

unset NOMAD_MESH_KEY
export NOMAD_MESH_KEY_FILE="$TMP/node_key.hex"
NODE0_LOG="$TMP/node0.log"
NODE1_LOG="$TMP/node1.log"
NODE0_ARGS="--id 0 --listen 127.0.0.1:19801 --peers 1@127.0.0.1:19802 --ledger $TMP/node0.jsonl --ver 2 --digest 0xa77e0002 --interval-ms 40 --identity $TMP/ids/node0.hex --pubkeys $TMP/ids/pubkeys.txt"
NODE1_ARGS="--id 1 --listen 127.0.0.1:19802 --peers 0@127.0.0.1:19801 --ledger $TMP/node1.jsonl --interval-ms 40 --identity $TMP/ids/node1.hex --pubkeys $TMP/ids/pubkeys.txt"
"$COYOTE" node $NODE0_ARGS > "$NODE0_LOG" 2>&1 &
NODE0_PID=$!
for _ in $(seq 1 50); do grep -q "listening" "$NODE0_LOG" 2>/dev/null && break; sleep 0.1; done
grep -q "nomad node listening on 127.0.0.1:19801 id 0" "$NODE0_LOG" || { cat "$NODE0_LOG" >&2; fail "node 0 did not bind"; }

# wrong-key frame must be rejected by the live node
NOMAD_MESH_KEY_FILE="$TMP/wrong_key.hex" "$COYOTE" send --id 0 --to 1 --via 127.0.0.1:19801 --bundle 99 --data wrong-key --ttl 4 > "$TMP/send_wrong.log" 2>&1 || fail "wrong-key send transport"
for _ in $(seq 1 40); do grep -q "reject frame" "$NODE0_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "reject frame" "$NODE0_LOG" || { cat "$NODE0_LOG" >&2; fail "node 0 accepted a wrong-key frame"; }
echo "  ✓ wrong-key frame rejected by live node"

# destination node is down: source node must hold the bundle (real partition)
"$COYOTE" send --id 0 --to 1 --via 127.0.0.1:19801 --bundle 9 --data "field-order" --ttl 200 > "$TMP/send1.log" 2>&1 || { cat "$TMP/send1.log" >&2; fail "send bundle 9"; }
assert_has "$TMP/send1.log" "nomad send bundle 9 src 0 dst 1"
for _ in $(seq 1 60); do grep -q "held bundle 9 from 0 dst 1" "$NODE0_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "held bundle 9 from 0 dst 1" "$NODE0_LOG" || { cat "$NODE0_LOG" >&2; fail "node 0 did not hold bundle across partition"; }
sleep 0.2
grep -q "delivered bundle 9" "$NODE1_LOG" 2>/dev/null && fail "bundle 9 delivered while destination node was down"

# bring the destination up: state converges, held bundle is delivered and ACKed
"$COYOTE" node $NODE1_ARGS > "$NODE1_LOG" 2>&1 &
NODE1_PID=$!
for _ in $(seq 1 120); do grep -q "delivered bundle 9 from 0" "$NODE1_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "delivered bundle 9 from 0" "$NODE1_LOG" || { cat "$NODE1_LOG" >&2; fail "node 1 did not receive held bundle after it started"; }
for _ in $(seq 1 80); do grep -q "sync from 0 state_ver 2 state_digest 0xa77e0002" "$NODE1_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "sync from 0 state_ver 2 state_digest 0xa77e0002" "$NODE1_LOG" || { cat "$NODE1_LOG" >&2; fail "node 1 did not converge state from node 0"; }
for _ in $(seq 1 80); do grep -q "ack bundle 9 from 0" "$NODE0_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "ack bundle 9 from 0" "$NODE0_LOG" || { cat "$NODE0_LOG" >&2; fail "node 0 did not receive ACK for bundle 9"; }
"$COYOTE" verify-chain --file "$TMP/node1.jsonl" > "$TMP/verify_node1.log" 2>&1 || fail "verify node1 ledger"
assert_has "$TMP/verify_node1.log" "result ok"
grep -q '"kind":"bundle_delivered"' "$TMP/node1.jsonl" || fail "node1 ledger missing bundle_delivered"
echo "  ✓ bundle 9 held while node 1 was down, delivered and ACKed after node 1 started; state synced to ver 2"

# duplicate bundle must be ACKed but not delivered/logged twice
"$COYOTE" send --id 0 --to 1 --via 127.0.0.1:19801 --bundle 9 --data "field-order-dup" --ttl 100 > "$TMP/send1dup.log" 2>&1 || fail "duplicate send bundle 9"
sleep 0.3
[ "$(grep -c 'delivered bundle 9 from 0' "$NODE1_LOG" || true)" -eq 1 ] || fail "duplicate bundle 9 was delivered more than once"
[ "$(grep -c '"kind":"bundle_delivered"' "$TMP/node1.jsonl" || true)" -eq 1 ] || fail "duplicate bundle 9 wrote a second ledger entry"
echo "  ✓ duplicate bundle 9 did not deliver or ledger twice"

# restart persistence: stop node 1, restart it on the same ledger and state
kill "$NODE1_PID" 2>/dev/null || true
wait "$NODE1_PID" 2>/dev/null || true
NODE1_PID=""
BEFORE="$(wc -l < "$TMP/node1.jsonl" | tr -d ' ')"
NODE1_RESTART_LOG="$TMP/node1_restart.log"
"$COYOTE" node $NODE1_ARGS > "$NODE1_RESTART_LOG" 2>&1 &
NODE1_PID=$!
for _ in $(seq 1 80); do grep -q "listening" "$NODE1_RESTART_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "listening" "$NODE1_RESTART_LOG" || { cat "$NODE1_RESTART_LOG" >&2; fail "restarted node 1 did not bind"; }
grep -q "restored state held 0 delivered 1" "$NODE1_RESTART_LOG" || { cat "$NODE1_RESTART_LOG" >&2; fail "restarted node 1 did not restore delivered state"; }
"$COYOTE" send --id 0 --to 1 --via 127.0.0.1:19801 --bundle 10 --data "after-restart" --ttl 100 > "$TMP/send2.log" 2>&1 || fail "send bundle 10"
for _ in $(seq 1 120); do grep -q "delivered bundle 10 from 0" "$NODE1_RESTART_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "delivered bundle 10 from 0" "$NODE1_RESTART_LOG" || { cat "$NODE1_RESTART_LOG" >&2; fail "restarted node 1 did not deliver bundle 10"; }
"$COYOTE" verify-chain --file "$TMP/node1.jsonl" > "$TMP/verify_node1_restart.log" 2>&1 || { cat "$TMP/verify_node1_restart.log" >&2; fail "node1 ledger invalid after restart"; }
assert_has "$TMP/verify_node1_restart.log" "result ok"
AFTER="$(wc -l < "$TMP/node1.jsonl" | tr -d ' ')"
[ "$AFTER" -gt "$BEFORE" ] || fail "node ledger did not grow after restart ($BEFORE -> $AFTER)"
# resend bundle 10: delivered dedup must survive the restart
"$COYOTE" send --id 0 --to 1 --via 127.0.0.1:19801 --bundle 10 --data "after-restart-dup" --ttl 100 > "$TMP/send2dup.log" 2>&1 || fail "duplicate send bundle 10"
sleep 0.3
[ "$(grep -c 'delivered bundle 10 from 0' "$NODE1_RESTART_LOG" || true)" -eq 1 ] || fail "restarted node 1 delivered duplicate bundle 10 again"
[ "$(grep -c '"kind":"bundle_delivered","tick":[0-9]*,"actor":0,"detail":10,' "$TMP/node1.jsonl" || true)" -eq 1 ] || fail "restarted node 1 wrote a duplicate bundle 10 ledger entry"
echo "  ✓ node 1 restarted on the same ledger + state: chain valid, entries $BEFORE -> $AFTER, bundle 10 delivered once, duplicate suppressed"

# held bundles must survive a relay restart (persistent store-and-forward)
kill "$NODE1_PID" 2>/dev/null || true
wait "$NODE1_PID" 2>/dev/null || true
NODE1_PID=""
"$COYOTE" send --id 0 --to 1 --via 127.0.0.1:19801 --bundle 11 --data "held-across-restart" --ttl 200 > "$TMP/send3.log" 2>&1 || fail "send bundle 11"
for _ in $(seq 1 60); do grep -q "held bundle 11 from 0 dst 1" "$NODE0_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "held bundle 11 from 0 dst 1" "$NODE0_LOG" || { cat "$NODE0_LOG" >&2; fail "node 0 did not hold bundle 11"; }
sleep 0.2
kill "$NODE0_PID" 2>/dev/null || true
wait "$NODE0_PID" 2>/dev/null || true
NODE0_PID=""
[ -f "$TMP/node0.jsonl.state.json" ] || fail "node 0 state file missing"
NODE0_RESTART_LOG="$TMP/node0_restart.log"
"$COYOTE" node $NODE0_ARGS > "$NODE0_RESTART_LOG" 2>&1 &
NODE0_PID=$!
for _ in $(seq 1 80); do grep -q "listening" "$NODE0_RESTART_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "nomad node restored state held 1" "$NODE0_RESTART_LOG" || { cat "$NODE0_RESTART_LOG" >&2; fail "restarted node 0 did not restore held bundle"; }
NODE1_FINAL_LOG="$TMP/node1_final.log"
"$COYOTE" node $NODE1_ARGS > "$NODE1_FINAL_LOG" 2>&1 &
NODE1_PID=$!
for _ in $(seq 1 160); do grep -q "delivered bundle 11 from 0" "$NODE1_FINAL_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "delivered bundle 11 from 0" "$NODE1_FINAL_LOG" || { cat "$NODE1_FINAL_LOG" >&2; cat "$NODE0_RESTART_LOG" >&2; fail "bundle 11 held across node 0 restart was not delivered"; }
for _ in $(seq 1 80); do grep -q "ack bundle 11 from 0" "$NODE0_RESTART_LOG" 2>/dev/null && break; sleep 0.05; done
grep -q "ack bundle 11 from 0" "$NODE0_RESTART_LOG" || { cat "$NODE0_RESTART_LOG" >&2; fail "restarted node 0 did not receive ACK for bundle 11"; }
"$COYOTE" verify-chain --file "$TMP/node1.jsonl" > "$TMP/verify_node1_final.log" 2>&1 || { cat "$TMP/verify_node1_final.log" >&2; fail "node1 ledger invalid after final restart"; }
assert_has "$TMP/verify_node1_final.log" "result ok"
"$COYOTE" verify-chain --file "$TMP/node0.jsonl" > "$TMP/verify_node0_final.log" 2>&1 || { cat "$TMP/verify_node0_final.log" >&2; fail "node0 ledger invalid after restart"; }
assert_has "$TMP/verify_node0_final.log" "result ok"
echo "  ✓ held bundle 11 survived node 0 restart and was delivered/ACKed; both ledgers verify"
kill "$NODE0_PID" "$NODE1_PID" 2>/dev/null || true
wait "$NODE0_PID" "$NODE1_PID" 2>/dev/null || true
NODE0_PID=""; NODE1_PID=""
unset NOMAD_MESH_KEY_FILE
export NOMAD_MESH_KEY='nomad-test-key-32-bytes-minimum!!'


echo "== 11. live 32-node UDP signed consensus: 10 malicious processes, real Ed25519 votes, 0 corrupted commits =="
unset NOMAD_MESH_KEY
export NOMAD_MESH_KEY_FILE="$TMP/node_key.hex"
: > "$TMP/byz_node_pids"
BYZ_LOG_DIR="$TMP/byznet"
mkdir -p "$BYZ_LOG_DIR"
for i in $(seq 0 31); do
    port=$((19900 + i))
    peers=""
    for j in $(seq 0 31); do
        if [ "$j" -ne "$i" ]; then
            pj=$((19900 + j))
            if [ -z "$peers" ]; then
                peers="$j@127.0.0.1:$pj"
            else
                peers="$peers,$j@127.0.0.1:$pj"
            fi
        fi
    done
    if [ $((i % 3)) -eq 2 ]; then
        "$COYOTE" node --id "$i" --listen "127.0.0.1:$port" --peers "$peers" --ledger "$BYZ_LOG_DIR/node$i.jsonl" --identity "$TMP/ids/node$i.hex" --pubkeys "$TMP/ids/pubkeys.txt" --interval-ms 20 --value 0x1234abcd --round-timeout 60 --malicious > "$BYZ_LOG_DIR/node$i.log" 2>&1 &
    else
        "$COYOTE" node --id "$i" --listen "127.0.0.1:$port" --peers "$peers" --ledger "$BYZ_LOG_DIR/node$i.jsonl" --identity "$TMP/ids/node$i.hex" --pubkeys "$TMP/ids/pubkeys.txt" --interval-ms 20 --value 0x1234abcd --round-timeout 60 > "$BYZ_LOG_DIR/node$i.log" 2>&1 &
    fi
    echo $! >> "$TMP/byz_node_pids"
done
for _ in $(seq 1 900); do
    c="$(grep -c 'nomad node commit round' "$BYZ_LOG_DIR/node0.log" 2>/dev/null || true)"
    q="$(grep -c 'quarantine peer' "$BYZ_LOG_DIR/node0.log" 2>/dev/null || true)"
    if [ "${c:-0}" -ge 3 ] && [ "${q:-0}" -ge 10 ]; then
        break
    fi
    sleep 0.05
done
tail -n 6 "$BYZ_LOG_DIR/node0.log" >&2 || true
[ "$(grep -c 'nomad node commit round' "$BYZ_LOG_DIR/node0.log" 2>/dev/null || true)" -ge 3 ] || fail "live consensus node 0 did not commit 3 rounds"
[ "$(grep -c 'quarantine peer' "$BYZ_LOG_DIR/node0.log" 2>/dev/null || true)" -eq 10 ] || fail "node 0 quarantined peers (expected 10)"
grep -q 'reason equivocation' "$BYZ_LOG_DIR/node0.log" || fail "node 0 did not detect equivocation"
grep -q 'nomad node commit round 0 value 0x1234abcd signatures 22 ' "$BYZ_LOG_DIR/node0.log" || { tail -n 20 "$BYZ_LOG_DIR/node0.log" >&2; fail "round 0 did not commit the configured value with 22 signatures"; }
QIDS="$(awk '/quarantine peer/ {for(i=1;i<=NF;i++) if($i=="peer"){print $(i+1); break}}' "$BYZ_LOG_DIR/node0.log" | sort -n | tr '\n' ' ')"
[ "$QIDS" = "2 5 8 11 14 17 20 23 26 29 " ] || fail "quarantined ids mismatch: $QIDS"
NODE0_COMMITS="$TMP/node0_commits.txt"
awk '/nomad node commit round/ {for(i=1;i<=NF;i++){if($i=="round") r=$(i+1); if($i=="value") v=$(i+1); if($i=="signatures") s=$(i+1)} print r, v, s}' "$BYZ_LOG_DIR/node0.log" | sort -n > "$NODE0_COMMITS"
DISTINCT="$(awk '{print $2}' "$NODE0_COMMITS" | sort -u | wc -l | tr -d ' ')"
[ "$DISTINCT" -ge 3 ] || fail "committed values are not distinct across rounds (distinct=$DISTINCT)"
awk '$2 == "0x1234abcd" {found=1} END {exit found?0:1}' "$NODE0_COMMITS" || fail "configured arbitrary value missing from commits"
HONEST_COMMITS=0
for i in $(seq 0 31); do
    if [ $((i % 3)) -ne 2 ]; then
        log="$BYZ_LOG_DIR/node$i.log"
        for _ in $(seq 1 400); do
            cnt="$(grep -c 'nomad node commit round' "$log" 2>/dev/null || true)"
            [ "${cnt:-0}" -ge 3 ] && break
            sleep 0.05
        done
        cnt="$(grep -c 'nomad node commit round' "$log" 2>/dev/null || true)"
        [ "${cnt:-0}" -ge 3 ] || { tail -n 20 "$log" >&2; fail "honest node $i did not commit 3 rounds"; }
        awk '/nomad node commit round/ {for(k=1;k<=NF;k++){if($k=="round") r=$(k+1); if($k=="value") v=$(k+1); if($k=="signatures") s=$(k+1)} print r, v, s}' "$log" | sort -n > "$TMP/node_commits_$i.txt"
        awk '$3 < 22 {bad=1} END {exit bad?1:0}' "$TMP/node_commits_$i.txt" || fail "honest node $i committed with fewer than 22 signatures"
        HONEST_COMMITS=$((HONEST_COMMITS + 1))
    fi
done
[ "$HONEST_COMMITS" -eq 22 ] || fail "expected 22 honest commits, got $HONEST_COMMITS"
awk '/nomad node commit round/ {for(k=1;k<=NF;k++){if($k=="round") r=$(k+1); if($k=="value") v=$(k+1)} print r, v}' "$BYZ_LOG_DIR"/node*.log | sort -n | awk '{if (($1 in seen) && seen[$1] != $2) bad=1; seen[$1]=$2} END {exit bad?1:0}' || fail "honest nodes committed different values for the same round"
CORRUPT="$(cat "$BYZ_LOG_DIR"/node*.log | grep 'nomad node commit' | grep -vc 'corrupted 0' || true)"
[ "${CORRUPT:-0}" -eq 0 ] || fail "corrupted commit observed"
"$COYOTE" verify-chain --file "$BYZ_LOG_DIR/node0.jsonl" > "$TMP/verify_byznet.log" 2>&1 || { cat "$TMP/verify_byznet.log" >&2; fail "verify live byzantine node ledger"; }
assert_has "$TMP/verify_byznet.log" "result ok"
[ "$(grep -c '"kind":"byzantine_quarantine"' "$BYZ_LOG_DIR/node0.jsonl")" -eq 10 ] || fail "live node0 ledger quarantine count"
[ "$(grep -c '"kind":"capability_revoke"' "$BYZ_LOG_DIR/node0.jsonl")" -eq 10 ] || fail "live node0 ledger cap revoke count"
[ "$(grep -c '"kind":"quorum_commit"' "$BYZ_LOG_DIR/node0.jsonl")" -ge 3 ] || fail "live node0 ledger quorum commit count"
grep -q '"quarantined":' "$BYZ_LOG_DIR/node0.jsonl.state.json" || fail "live node0 state file missing quarantined state"
while read -r p; do kill "$p" 2>/dev/null || true; done < "$TMP/byz_node_pids"
: > "$TMP/byz_node_pids"
unset NOMAD_MESH_KEY_FILE
export NOMAD_MESH_KEY='nomad-test-key-32-bytes-minimum!!'
echo "  ✓ 32 live UDP node processes: 22 honest committed $DISTINCT distinct values with 22 Ed25519 signatures per round; 10 equivocating peers (2..29) quarantined; 0 corrupted commits"

echo "ALL COYOTE-NOMAD PROOFS PASSED"
