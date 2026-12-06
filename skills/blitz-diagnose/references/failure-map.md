# Failure map

| Symptom | Distinguish | Safe local check |
| --- | --- | --- |
| Discovery refused | Wrong version, not old handshake required | Discovery contract and exact request metadata |
| HTTP denied before dispatch | Header/body mismatch versus access denial | Route and auth policy fixtures; valid mirrors and bounded challenges |
| Client cannot decode tool result | Normal complete, MRTR input_required, task alternate result | SDK-specific adapter, supported extension and result schema |
| Skill does not load | Unsupported extension, unlisted file, digest/size/frontmatter mismatch | Held static entry and verified loader; never force dynamic approval |
| Unexpected/stale resource | URI guard, expired overflow, cache partition | Decoded byte and TTL tests at boundary; authorized re-read |
| Missing update | Unsupported filter, wrong subscription ID, stream loss | Acknowledgment and matching notifications, explicit reconnect |
| Task stays working | Worker not progressing, waiting for input, cancellation pending | tasks/get and state-store/worker tests; cancel ack is not terminal status |
| UI missing | No negotiated Apps, invalid URI/CSP, host renderer | Resource binding and compact model result; host sandbox policy |
| More context bytes | Catalog order/size, loaded instructions, link-follow | Synthetic byte meter; do not infer provider cache or usage |
| Unexpected draft feature | Default import/registration or negotiation error | Stable-disable tests and explicit preview path |

Keep refusal, unsupported coverage, application errors and missing
evidence distinct. If a documented interop pair or field is unsupported,
report that boundary instead of introducing an unreviewed proxy or
compatibility downgrade.
