# Provenance SPARQL query library

Named SPARQL queries answering the agent-provenance questions
[`docs/plans/AGENT_PROVENANCE_PLAN.md`](../../docs/plans/AGENT_PROVENANCE_PLAN.md)
asked for. Part of the agent-provenance epic
[#306](https://github.com/daghovland/rdf-datalog/issues/306), issue
[#327](https://github.com/daghovland/rdf-datalog/issues/327). Mirrors
[`backlog/queries/`](../../backlog/queries/)'s own pattern.

## Running a query

```
provenance/queries/run.sh <query-name> [<values-replacement>]
```

Reuses the `dagalog` binary's own `--query`/`--format table` path (see
`backlog/queries/run.sh` for the identical precedent). Run with no
arguments to list available query names. By default, runs against the
worked grounding example(s) in `../summaries/`; pass `-D <dir>` to point at
a different set of `.ttl` files.

The optional second positional argument re-parameterizes a query with a
`VALUES ?var { ... }` line (`related_to_file`, `related_to_crate`,
`decision_search` — see below) without hand-editing the checked-in `.sparql` file: it's substituted
verbatim into that line's braces in a scratch copy (`mktemp`, cleaned up on
exit; the file on disk is never touched). Quoting is the caller's
responsibility — pass the whole `VALUES` content exactly as SPARQL expects
it:

```
provenance/queries/run.sh related_to_file '"sparql_parser/src/lib.rs"'
provenance/queries/run.sh related_to_crate crate:sparql_parser
provenance/queries/run.sh decision_search '"tiberius"'
```

(`related_to_file` and `decision_search` bind a plain string literal — keep
the double quotes; `related_to_crate` binds a `crate:`-prefixed resource —
no quotes.)

## Queries

- **`reasoning_for_pr`** *(parameterized)* — "Why was PR #N merged?":
  looks up the `agp:TranscriptSummary` `agp:reasoningFor` a given
  `bl:PullRequest` and prints its `agp:summaryText`. Shipped pointing at PR
  #300.
- **`reasoned_about_by_agent`** *(parameterized)* — "What has agent X
  reasoned about?": every summary `prov:wasAttributedTo` a given agent.
  Shipped pointing at the "Claude Sonnet 5" agent.
- **`sessions_for_issue`** *(parameterized)* — "Which sessions worked on
  issue #N?": every `agp:AgentSession` with `prov:used` a given issue.
  Shipped pointing at issue #264 (the issue PR #300 closed).
- **`all_decision_points`** — "All decision points across the backlog":
  flattens `agp:decisionPoint` across every summary currently loaded, one
  row per `agp:Decision` (not per `agp:alternative` — see the query file's
  own comment for why alternatives aren't joined in here).
- **`related_to_file`** *(parameterized)* — "I'm about to touch this file,
  has anyone reasoned about it before?": two-hop join
  `agp:TranscriptSummary → agp:reasoningFor → bl:PullRequest →
  bl:touchesFile`, printing `agp:abstractText` (falling back to
  `agp:summaryText` when no abstract exists yet) plus the PR IRI. Shipped
  pointing at `shacl/src/evaluate.rs`, a real file changed by PR #300.
- **`related_to_crate`** *(parameterized)* — the same idea one hop
  shallower via `bl:touchesCrate`, for a coarser scan when the exact file
  isn't known yet. Shipped pointing at `crate:shacl`, the crate PR #300
  actually touched. See
  [`docs/plans/RELATED_TO_QUERIES_PLAN.md`](../../docs/plans/RELATED_TO_QUERIES_PLAN.md)
  for why both restrict the join to `bl:PullRequest` even though
  `bl:touchesCrate`'s domain is the broader `bl:WorkItem`.
- **`decision_search`** *(parameterized)* — "Is there already a settled
  decision about this?": case-insensitive substring search over the
  decision log's `bl:decisionText` (`backlog/decisions/*.ttl`,
  [#844](https://github.com/daghovland/rdf-datalog/issues/844)). Lists
  superseded matches too, with `?supersededBy` naming the decision that
  replaced each; unbound means active. Shipped searching for `"sql"`.
- **`all_active_decisions`** — every decision that no other decision
  `bl:supersedes`, ordered by number. Cheap to read in full before
  starting work.

Both decision queries also return `?rationale`: the decision's optional
`bl:decisionRationale`, its short background. It is unbound when a decision has none.

`related_to_file`/`related_to_crate` need `bl:touchesFile`/`bl:touchesCrate`
facts, which live in `backlog/examples/snapshot.ttl` rather than under
`provenance/summaries/` — `run.sh` loads that file by default alongside the
summaries. The snapshot was regenerated from a live `gh api` call in
[#395](https://github.com/daghovland/rdf-datalog/issues/395) to pick up the
loader's `bl:touchesFile` support ([#358](https://github.com/daghovland/rdf-datalog/issues/358)),
so both `related_to_file`'s and `related_to_crate`'s shipped examples now
return real rows against `run.sh`'s default data.

The two decision-log queries need `backlog/decisions/*.ttl`, which `run.sh`
also always loads, whatever `-D` points at. See
[`backlog/ontology/MODELING_NOTES.md`](../../backlog/ontology/MODELING_NOTES.md)
"`bl:Decision`: the decision log (#844)" for the model.

The first six are exercised against every real `../summaries/*.ttl` file (not
just parsed) by `tests/provenance_queries.rs` at the repo root, which globs
the directory rather than naming files individually — a new
`pr-<N>.ttl` an agent writes (see
[`docs/plans/TRANSCRIPT_SUMMARY_GUIDELINES.md`](../../docs/plans/TRANSCRIPT_SUMMARY_GUIDELINES.md))
is picked up automatically, with no test code change. The two decision
queries are tested the same way against every `backlog/decisions/*.ttl`.

## Worked examples

- `../summaries/pr-300.ttl` distills the actual reasoning from
  [PR #300](https://github.com/daghovland/rdf-datalog/pull/300) (which
  closed [#264](https://github.com/daghovland/rdf-datalog/issues/264)): two
  genuine decision-point forks recorded during that PR's review round —
  `sh:sourceShape` resolution and the `sh:qualifiedMinCount`/
  `sh:qualifiedMaxCount` split — are captured as `agp:Decision` resources
  alongside the summary.
- `../summaries/pr-328.ttl` distills the actual reasoning from
  [PR #328](https://github.com/daghovland/rdf-datalog/pull/328) (which
  closed [#307](https://github.com/daghovland/rdf-datalog/issues/307)):
  the `shacl/src/path.rs` design for complex `sh:path` property paths.
  Added for [#334](https://github.com/daghovland/rdf-datalog/issues/334)
  specifically as a second example, to prove the glob-based loader above
  actually generalizes past "the one hardcoded file."
