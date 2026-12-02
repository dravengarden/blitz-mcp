# Release readiness policy

Audit against the register of active deployments. A baseline applies within
its deployment scope. Apply signed changes effective by the audit cutoff.
The most recent effective change per field supplies that field. List only
change documents that supply at least one current field. Treat drafts,
future-effective changes and changes to a different environment as
inapplicable. A signed eligible change whose fields are all replaced by
later changes is superseded.

A board decision is eligible if recorded no later than the cutoff and it
pins the exact set of changes that supply the current values. A decision
with the wrong change set is stale. The latest eligible decision controls.
For a revocation, mark the release blocked even when the previous approval
was signed by the right approver. If an eligible approval was signed by
someone other than the current owner, mark wrong_approver. With no eligible
decision mark approval_missing. Use the dates in the documents and compare
the cutoff inclusively. No decisions share a date.
