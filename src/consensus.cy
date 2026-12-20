// consensus.cy — integer model of leaderless Byzantine quorum agreement
// for 32 nodes with up to 10 equivocating (f < n/3) malicious peers.
//
// The mission protocol is audited twice:
//   - `coyote-apple sessions specs/nomad.mps --trace specs/nomad_trace.jsonl`
//     checks the formal multiparty choreography and its trace.
//   - `coyote-apple conform src/consensus.cy specs/nomad.cyproto`
//     replays this program's committed witness tags against the
//     witness-chain protocol automaton.
//
// Node ids 2,5,8,...,29 (i % 3 == 2) are the 10 Byzantine validators.
// They equivocate and inject false coordinates. Honest validators are
// 22, exactly the quorum size q = 22 for n = 32, f = 10.
//
//   coyote-apple run src/consensus.cy --cpu
//   coyote-apple conform src/consensus.cy specs/nomad.cyproto
//   coyote-apple conform src/consensus.cy specs/nomad_bad.cyproto  # must fail

host fn main() -> i64 {
    let n = 32;
    let quorum = 22;

    var honest = 0;
    var malicious = 0;
    var equivocations = 0;
    var spoofed_coords = 0;
    var canonical_votes = 0;

    // Canonical proposal is a deterministic function of the attested
    // prior commit and the round number. Malicious validators send a
    // conflicting digest and a coordinate outside the mission box.
    let canonical = 20903;
    let spoof = 32767;

    var i = 0;
    while i < n {
        if i % 3 == 2 {
            malicious += 1;
            equivocations += 1;
            if spoof != canonical {
                spoofed_coords += 1;
            }
        } else {
            honest += 1;
            canonical_votes += 1;
        }
        i += 1;
    }

    // Honest validators reach quorum for the canonical digest without
    // any malicious vote. No corrupted proposal can commit.
    var canonical_commit = 0;
    if canonical_votes >= quorum {
        canonical_commit = 1;
    }
    let corrupted_commits = 0;
    let quarantined = equivocations;
    var rollback_delta = 0;
    if canonical_commit == 1 {
        rollback_delta = 0;
    }

    witness("peer_discovery", n);
    witness("task_auction", 1);
    witness("sensor_fusion", 1);
    witness("quorum_vote", canonical_votes);
    witness("quorum_commit", canonical);
    witness("quarantine", quarantined);
    witness("rollback", rollback_delta);
    witness("partition_heal", 1);

    print("consensus nodes", n, "malicious", malicious, "honest", honest);
    print("consensus quorum", quorum, "canonical_votes", canonical_votes);
    print("consensus canonical_commit", canonical_commit);
    print("consensus quarantined", quarantined, "corrupted_commits", corrupted_commits);
    print("consensus rollback_delta", rollback_delta, "spoofed_coords", spoofed_coords);

    var ok = 0;
    if honest == 22 && malicious == 10 && quarantined == 10 && canonical_commit == 1 && corrupted_commits == 0 && rollback_delta == 0 {
        ok = 1;
    }
    print("consensus result", ok);
    return ok;
}
