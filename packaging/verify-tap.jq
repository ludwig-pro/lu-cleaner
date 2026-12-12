# Keep in sync with signed_digest in src/update.rs.
.[0] | .author.login == "github-actions[bot]" and .author.id == 41898282
  and .committer.login == "web-flow" and .committer.id == 19864447
  and .commit.message == $msg and .commit.verification.verified == true
