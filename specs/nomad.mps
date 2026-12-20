# nomad.mps — the coyote-nomad mission choreography.
#
# Four roles cover the disconnected-fleet loop: a scout originates
# discovery and sensor data, a relay carries delay-tolerant traffic,
# a lead coordinates task auctioning, and a peer votes without a
# permanent leader. The awarded/denied choice reconverges on the same
# continuation for the uninvolved roles, so every role's projection is
# defined and the ensemble cannot deadlock.

session NomadMission {
  roles Scout, Relay, Lead, Peer;
  Scout -> Relay : discover(str);
  Relay -> Lead : peer(str);
  Lead -> Peer : auction(str);
  Peer -> Lead : bid(str);
  Lead -> Peer : {
    awarded(str) {
      Lead -> Scout : award(str);
      Scout -> Relay : sensor(str);
      Relay -> Lead : fusion(str);
      Lead -> Peer : quorum(str);
      Peer -> Relay : commit(str);
      Relay -> Scout : heal(str);
      end
    },
    denied(str) {
      Lead -> Scout : award(str);
      Scout -> Relay : sensor(str);
      Relay -> Lead : fusion(str);
      Lead -> Peer : quorum(str);
      Peer -> Relay : commit(str);
      Relay -> Scout : heal(str);
      end
    }
  }
}
