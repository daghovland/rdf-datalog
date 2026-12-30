---
name: provenance-check
description: Look up past decisions and provenance before implementing an issue, write the PR's "Prior provenance checked" section, or log a new decision file. Use at step 2b of the implementation workflow.
---

**Check accumulated provenance for related past work** before delegating. This step, the `## Prior provenance checked` PR section and the step 6b summary apply only to **implementation** work (code changes); PRs that only change documentation, the workflow or instructions, or tests skip all three. (Issue [#353](https://github.com/daghovland/rdf-datalog/issues/353), part of the agent-provenance epic [#306](https://github.com/daghovland/rdf-datalog/issues/306) — see [`docs/plans/PROVENANCE_QUERY_WORKFLOW_PLAN.md`](../../../docs/plans/PROVENANCE_QUERY_WORKFLOW_PLAN.md)). This is a lookup/nudge, not a hard gate — cheap, and worth doing even when nothing turns up.

For each file the issue looks likely to touch:
```bash
provenance/queries/run.sh related_to_file '"path/to/file.rs"'
```
(note the literal double quotes inside the single quotes — `bl:touchesFile` is a string-valued path, not an IRI). If the exact files aren't known yet, scan the whole crate instead:
```bash
provenance/queries/run.sh related_to_crate crate:crate_name
```
Read any hits' `agp:summaryText` (or the shorter `agp:abstractText` when present) before starting — this is how past decisions actually get reused instead of re-litigated. Also search the **decision log** ([#844](https://github.com/daghovland/rdf-datalog/issues/844), `backlog/decisions/decision-<N>.ttl`) for anything relevant to the issue, with a keyword or two:
```bash
provenance/queries/run.sh decision_search '"keyword"'
provenance/queries/run.sh all_active_decisions
```
If what you are about to do would contradict or change an existing **active** decision, stop and ask Dag. Do not add a decision that disagrees with an active one, and do not add a `bl:supersedes` link yourself without his say-so. A superseding decision is attributed to Dag (`prov:wasAttributedTo` a `prov:Person`; SHACL enforces this), and when he approved it in chat, its text says so. Never edit a committed decision file; supersede it instead. To log a new decision (yours or one Dag makes in chat), add `backlog/decisions/decision-<N>.ttl` with `<N>` = current highest number + 1, copying an existing file's shape: one sentence of at most 300 characters. SHACL checks structure only (fields, unique numbers, that `bl:supersedes` points at a decision); whether two decisions contradict in meaning is something only reading them can tell. See [`backlog/ontology/MODELING_NOTES.md`](../../../backlog/ontology/MODELING_NOTES.md) "`bl:Decision`: the decision log (#844)". Note which files/crates you checked and what you found (or didn't); step 6 requires reporting this in the PR description, in the fixed format below, so record it now rather than reconstructing it later.

**Trace format (required in the PR description, step 6):** a `## Prior provenance checked` section with two lines, so the outcome is greppable and consistent across PRs rather than free-form prose that could be phrased differently every time:
```
queried: <files/crates checked, e.g. `sparql_parser/src/lib.rs`, `crate:sparql_parser`>
provenance-checked: applied — #<PR>[, #<PR>...]
```
or
```
queried: <files/crates checked>
provenance-checked: none-relevant
```
or, when the step was deliberately skipped (e.g. the issue only touches brand-new files with no prior history to look up) — an explicit `skipped` line, not silence, so "chose not to check" stays distinguishable from "forgot to write the section":
```
provenance-checked: skipped — <reason>
```
This is intentionally measurable, not just a compliance nudge: the point (per Dag, [#353](https://github.com/daghovland/rdf-datalog/issues/353)) is to later be able to tell whether checking provenance actually made agents more efficient/grounded, which requires a visible, auditable trace of what happened at this step, not just "read it and proceed" silently.
