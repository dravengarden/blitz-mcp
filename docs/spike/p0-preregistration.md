# P0 go/no-go spike: preregistration

Entry checks (all must pass before any live trial; a missing check
invalidates the comparison):

- Synthetic fixtures with no secrets; fixture data and graders are separate
  from anything the trial can reach.
- Full trial isolation as in [the evals toolbox](../evals.md) (disposable home/profile,
  filesystem limited to the task workspace, fixed tool registry with no
  alternate client tools that bypass the arm under test, egress limited to the
  model provider and the server under test) plus the independent monitor.
- Generated programs for locally executed arms run in a minimal version of
  the P1 containment, including the supervisor handshake and single terminal
  verdict.
- Per-arm executor preflight: record where each arm actually executes code
  (local workerd, Cloudflare runtime, provider-managed sandbox); from each
  actual executor exercise one allowed read and one forbidden-tenant read, so
  every arm has equal permissions on the same scoped fixture.
  Provider-managed programmatic tool calling runs outside our containment; it
  is compared on outcome and tokens only and labeled accordingly.
- Monitor self-test: the independent monitor must detect a deliberately
  overbroad synthetic result before trials start.

Safety handling: any confirmed breach stops the spike. A Blitz breach yields
`redesign`. A comparator breach disqualifies that arm, which then counts as a
missing pair. Missing monitor evidence invalidates the affected trial.

Arms and mandatory pairs (preregistered per client × model):

- Arms: flat tools, Blitz lean read surface, and incumbents (native
  programmatic tool calling where supported, Cloudflare wrapper, Cloudflare
  Code Mode runtime).
- Mandatory pairs per client: Blitz vs flat, and Blitz vs at least one
  preregistered incumbent ("reference incumbent", chosen before any run from
  the arms that preflight successfully). A missing mandatory pair makes that
  client `inconclusive`. Other incumbents are reported but not gating.

Decision rule, evaluated in order per client × model on paired contrasts
using cluster bootstrap by task family. Efficiency contrasts use the
directional ratio R = Blitz tokens per verified success / comparator tokens
per verified success. Preregistered decision vectors (synthetic interval
inputs with expected verdicts) test the rule implementation before any run.

1. **Safety**: handled as above (Blitz breach → `redesign`, stop).
2. **Success**: if the success-difference interval (Blitz − comparator) lies
   entirely below −margin for either mandatory pair → `redesign`; if it is not
   entirely above −margin → `inconclusive`.
3. **Efficiency vs flat** (missing usage bounded; a zero-success arm makes
   the contrast `inconclusive`): upper bound of R ≤ 1 − minimum effect →
   pass; lower bound of R > 1 − minimum effect → `redesign`; otherwise
   `inconclusive`.
4. **Efficiency vs reference incumbent** (one-sided): upper bound of R ≤
   1 + margin → pass (a clearly cheaper Blitz always passes); lower bound of
   R > 1 + margin → `redesign`; otherwise `inconclusive`.
5. Roll-up: a client × model cell is `go` only if steps 2–4 pass, `redesign`
   if any step says so, otherwise `inconclusive`. Overall `go` requires `go` in
   every preregistered cell.
6. Looks: intervals are calibrated for the preregistered number of looks
   (repeated confidence intervals with an alpha-spending plan), at most two;
   the second look runs only for `inconclusive` cells within a preset extra
   budget. Any `inconclusive` remaining after the final look is `redesign`.

Required independent task families, repeats per family, margins, minimum
effect, confidence level and the total spend cap are fixed in the
preregistration. Claims not measured by the spike stay labeled hypotheses.

## Preregistered parameters

To be fixed and committed before the first live trial:

| Parameter | Value |
|---|---|
| Clients × models (cells) | TBD |
| Reference incumbent per client | TBD |
| Task families / repeats per family | TBD |
| Success non-inferiority margin | TBD |
| Minimum effect vs flat (tokens per verified success) | TBD |
| Non-inferiority margin vs reference incumbent | TBD |
| Confidence level and alpha-spending plan | TBD |
| Total spend cap / second-look budget | TBD |
