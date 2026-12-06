# Statistical policy vectors

These are authored synthetic numeric cases retained from the v0.1 decision
vectors, independent of the archived wire protocol and removed crates. They
are regression inputs to `tools/decision_rule.py`,
`tools/decision_rule_ab_v1.py`, and `tools/decision_rule_insitu_v1.py`. The
case counts, estimated intervals, and outcomes are invented to cover decision
branches; they are not measured experiments, client claims, or transcripts.

Run `python3 -m unittest discover -s tools -p 'test_decision_rules.py' -v`.
