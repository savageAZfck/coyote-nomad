# nomad_consensus.mps — one committed consensus round choreography.
#
# Abstract phase order of the signed consensus executed by the node daemon
# and by `nomad byzantine-test --trace`: propose -> prevote -> precommit ->
# commit. `tests/prove_nomad.sh` replays the trace produced by the real
# in-process consensus run against this global type, so the formal check is
# driven by runtime output, not a hand-written fixture.

session NomadConsensus {
  roles Proposer, VoterA, VoterB;
  Proposer -> VoterA : propose(str);
  Proposer -> VoterB : propose(str);
  VoterA -> VoterB : prevote(str);
  VoterB -> VoterA : prevote(str);
  VoterA -> VoterB : precommit(str);
  VoterB -> VoterA : precommit(str);
  VoterA -> VoterB : commit(str);
  VoterB -> VoterA : commit(str);
}
