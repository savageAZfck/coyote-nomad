# nomad_bad.mps — deliberately unprojectable global type.
#
# Lead offers Peer a choice. In the `yes` branch Lead also tells Scout
# `done`; Scout is uninvolved in the choice and sees different
# projections in the two branches, so session projection must reject it.

session BadNomad {
  roles Scout, Relay, Lead, Peer;
  Lead -> Peer : {
    yes(str) {
      Lead -> Scout : done(str);
      end
    },
    no(str) {
      end
    }
  }
}
