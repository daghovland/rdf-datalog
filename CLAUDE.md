# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Test-driven development

New features follow test-driven development, in these phases:

1. Write the plan in the GitHub issue body, not as a markdown document in the repository.
2. Then tests are created, necessary code for the tests to compile is stubbed, the tests are ignored and no implementation is done
3. Implementation is done by going through all tests in some order that makes sence, probably from easiest first or after some phase or feature grouping.  For each test, unignore it, make enough code to implement and make it green, finally check for code smells. Only then go on to the next test.

Always create tests that cover new functionality before creating the functionality. The tests are initially ignored and tests are usually checked by the user before implementaiton.

## Github backlog

The backlog and progress overview is in the github project "Dagalog" https://github.com/users/daghovland/projects/11. 
All issues must be made under the Dagalog project, and they must either be epics, or sub-issues of epics. 
Documentation and architecture can be in local markdown, but information about what is complete, what is planned, what is in progress is 
in issues under this project in github. 
The top-level issues under the project are larger "epics". Most concrete work will be on a sub-issue and not on the top-level.

Include links to relevant epics (or issues) in markdwon documentation, and avoid mentioning work status in repository documentaton, use the issues for this.
Include links to relevant documentation in the issues and epics. Whenever mentioning documentation in the issue, create actual clickable links. 
Reference the current working branch of the repository in the issue when working on it. 

When marking code as incomplete, f.ex. tests that are ignored, dead code that is allowed, or comments with todo's, always link to one or more issues or epics that will fix it

**Follow-up work discovered mid-task must always become a real GitHub issue, not just prose.** When a plan doc, PR description, or investigation identifies deferred/out-of-scope work (e.g. "not built in this PR", "left as a follow-up", "a bigger lift than this issue's scope"), file it as an actual issue in the Dagalog project at Status `Todo`, unassigned, awaiting the user's review (per the rule below), at the point it's identified — do not just mention it in the plan/PR text and leave it there. Prose in a merged PR is easy to lose track of; an issue is trackable and searchable. This applies to every agent, including sub-agents delegated a task — brief them to file the issue themselves (at Status `Todo`) rather than only noting the gap for the orchestrating session to review later.

### Issue Status workflow

**Pickup gate: an agent may start an issue only when it is assigned to `dagalog-agent`.** Only Dag assigns issues. Agents never assign themselves, or anyone else, and never start an unassigned issue: not even one they filed themselves in the same session, however well-scoped it looks. A `ready` label on older issues is ignored.

The Dagalog project's Status field tracks progress. Status only advances, in this order:

| Status | Set by | Meaning |
|---|---|---|
| `Todo` | whoever files the issue (agents included) | Not started. When you file an issue, leave it at `Todo` and unassigned, and tell Dag it's awaiting his review. |
| `In Progress` | the agent, **immediately** on picking it up — before creating the worktree, and before delegating | Claimed. Never pick up an issue at `In Progress` or later, even if it's assigned to `dagalog-agent`, looks idle, or this session doesn't remember claiming it. Setting it late is what lets two agents grab the same issue. |
| `Review` | the agent, once the PR is open and CI is fully green | Work finished, awaiting Dag's review. Not merged, not closed. |
| `Done` | Dag only | The PR has merged. The issue closes on merge via `Closes #N`. |

So the issues an agent may pick up are those assigned to `dagalog-agent` at Status `Todo`. The old `Agent` Status option is being removed in [#860](https://github.com/daghovland/rdf-datalog/issues/860). Until then, an assigned issue at `Agent` counts the same as one at `Todo`, and an unassigned issue at `Agent` may not be picked up.

Set Status with `bash scripts/set-issue-status.sh <issue#> <Todo|"In Progress"|Review|Done>`. Agents never set `Done`, and **never merge a PR, under any circumstance** — not even with green CI and an independent review of the change. Dag always does the merge after his own look at the diff.

When you start an issue, comment on it with the working branch and worktree name.

### Agent GitHub identity

Agents act on GitHub as the machine account `dagalog-agent` (Write access), not as Dag ([#859](https://github.com/daghovland/rdf-datalog/issues/859)). `gh` calls and `git push` both authenticate with that account's token; Dag's own terminal keeps using his account. Never switch to Dag's credentials to get around a permission error: report it instead.

A ruleset on `main` enforces part of the workflow above: changes need a pull request with one approving review (an account can't approve its own PR), the required CI checks must pass, and force pushes and branch deletion are blocked. The ruleset doesn't stop a Write account from merging once Dag has approved, so the never-merge rule above still applies.

The environment the agents and subagents run in is prone to token limitation and rebooots.
Agents should therefore early in the work create a branch, push that branch to the repo and create a pull request.
The initial pull request can have minimal infomration initialy, but the branch should be pushed often, to avoid information loss.
But only the work relevant branch should be pushed to.

**Open the initial early PR as a draft** (`gh pr create --draft`), not a normal PR with "WIP"/"not yet ready for review" written into the body. Prose like that is easy to leave stale once the work actually finishes — mark the PR ready for review instead (`gh pr ready <N>`) once CI is green and the body has been filled in properly (see step 6). The draft/ready state is itself the signal; don't duplicate it as text that can drift out of sync with reality.

When finished finalize the pull request between that branch and main before removing the worktree. The pull request and issue should be linked so the issue becomes closed when the pull request is merged.

## Implementation workflow

All code changes (bug fixes, features) follow this workflow:

1. **Pick an issue** assigned to `dagalog-agent` and not yet `In Progress` (`gh issue list --assignee dagalog-agent`, then check its Status on the [Dagalog backlog](https://github.com/users/daghovland/projects/11)), and set it to `In Progress` right away (see [Issue Status workflow](#issue-status-workflow)).
2. **Create a worktree** for isolation:
   ```bash
   git worktree add .claude/worktrees/<branch-name> -b <branch-name>
   ```
2b. **Check accumulated provenance for related past work** before delegating. This step, the `## Prior provenance checked` PR section and the step 6b summary apply only to **implementation** work (code changes); PRs that only change documentation, the workflow or instructions, or tests skip all three. (Issue [#353](https://github.com/daghovland/rdf-datalog/issues/353), part of the agent-provenance epic [#306](https://github.com/daghovland/rdf-datalog/issues/306) — see [`docs/plans/PROVENANCE_QUERY_WORKFLOW_PLAN.md`](docs/plans/PROVENANCE_QUERY_WORKFLOW_PLAN.md)). This is a lookup/nudge, not a hard gate — cheap, and worth doing even when nothing turns up.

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
   If what you are about to do would contradict or change an existing **active** decision, stop and ask Dag. Do not add a decision that disagrees with an active one, and do not add a `bl:supersedes` link yourself without his say-so. A superseding decision is attributed to Dag (`prov:wasAttributedTo` a `prov:Person`; SHACL enforces this), and when he approved it in chat, its text says so. Never edit a committed decision file; supersede it instead. To log a new decision (yours or one Dag makes in chat), add `backlog/decisions/decision-<N>.ttl` with `<N>` = current highest number + 1, copying an existing file's shape: one sentence of at most 300 characters. SHACL checks structure only (fields, unique numbers, that `bl:supersedes` points at a decision); whether two decisions contradict in meaning is something only reading them can tell. See [`backlog/ontology/MODELING_NOTES.md`](backlog/ontology/MODELING_NOTES.md) "`bl:Decision`: the decision log (#844)". Note which files/crates you checked and what you found (or didn't); step 6 requires reporting this in the PR description, in the fixed format below, so record it now rather than reconstructing it later.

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
3. **Delegate sizeable implementation work to a sub-agent**: it keeps the orchestrating session's context small, which matters because sessions here are often interrupted. Small pieces (finishing a stranded PR, a provenance summary, a one-file fix) are cheaper to do directly. When delegating, point the sub-agent at the worktree path created in step 2 (plain `Agent` call, no `isolation` parameter — tell it to `cd` into that exact path for every command), and brief it with: the issue description, affected files, the TDD phase required, the worktree path, and any provenance hits found in step 2b.

   **Do not also pass `isolation: "worktree"` here.** It does not attach to the worktree you just created — it makes the harness create a *second*, separately-named worktree/branch of its own (`.claude/worktrees/agent-<id>` on a branch like `worktree-agent-<id>`) and the sub-agent works there instead, leaving the one from step 2 empty. You end up tracking two worktrees for one task, and anything referencing the step-2 branch name (the GitHub issue comment, this session's own bookkeeping) points at the wrong one. If you don't need a predictable branch name and are fine letting the harness pick, skip step 2 entirely and use `isolation: "worktree"` on its own instead — but then read the actual worktree/branch name back from the agent's result rather than assuming it matches what you asked for, and use *that* name in the issue comment and everywhere else.
4. **TDD inside the worktree** — sub-agent follows the red→green phases above. For pure refactors with no observable behavior change, one-pass (tests alongside implementation) is acceptable.
5. **Quality checks** before committing (run in the worktree):
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
6. **Commit, push, open a PR** with `Closes #<issue>` in the body (so the merge auto-closes the issue) and the `## Prior provenance checked` section from step 2b (required for implementation PRs — see that step for the exact format). If the PR was opened early as a draft (see above), finalize the body now (replace any placeholder text) and run `gh pr ready <N>` once CI is green — don't just leave stale "not ready" prose in a non-draft PR. Then set the issue to `Review`. Your job ends there: never merge (see [Issue Status workflow](#issue-status-workflow)).
6a. **Every PR states the decisions it rests on**, in a `## Decisions` section of its body. Unlike provenance, this applies to every PR: implementation, documentation, workflow and tests alike. Use one or both of these lines:
   ```
   guided-by: decision:11[, decision:N ...]
   adds: decision:N (one-line summary)[, ...]
   ```
   or, when no decision applies (a dependency bump, a typo fix):
   ```
   decisions: none — <reason>
   ```
   If a PR makes a choice that a later agent could reasonably make differently, the same PR adds a decision file for it (see step 2b for the format). Examples: behaviour a specification leaves open or that departs from one (decision 13), a repo-wide invariant, or a trade-off between named alternatives. Choices that only matter inside the PR stay `agp:decisionPoint`s in its step 6b summary. A decision file an agent proposes is attributed to its `prov:SoftwareAgent` and its header comment names the PR; Dag accepts it by merging, or asks for changes in review. Decisions 2 and 3 still hold: never edit a committed decision, and ask Dag before adding one that changes or contradicts an active decision. When delegating (step 3), name the active decisions that apply in the brief.
6b. **Write a PR summary** (implementation PRs only, see step 2b) before removing the worktree: one `provenance/summaries/pr-<N>.ttl` file giving the background of the PR you just finished: what problem it solves, which design choices were made and which alternatives were rejected, per [`docs/plans/TRANSCRIPT_SUMMARY_GUIDELINES.md`](docs/plans/TRANSCRIPT_SUMMARY_GUIDELINES.md) (issue [#334](https://github.com/daghovland/rdf-datalog/issues/334), part of the agent-provenance epic [#306](https://github.com/daghovland/rdf-datalog/issues/306)). Self-authored — you write your own summary, not a separate reviewing agent. `tests/provenance_queries.rs` picks up any new file under `provenance/summaries/` automatically and SHACL-validates it against `backlog/ontology/agentprov-shapes.ttl`.
7. **Remove the worktree** once the PR merges (keep it around until then — conflict-resolution or review-feedback commits may still need to land on the branch):
   ```bash
   git worktree remove .claude/worktrees/<branch-name>
   ```

**Recovering from interrupted sub-agents:** the environment is prone to mid-task interruption (reboots, hitting an API spend limit). A sub-agent that reports "done" or shows green CI is not proof the work is real — check `scripts/worktree-status.sh` first: it lists every worktree, its branch's ahead/behind vs `origin/<branch>`, and any uncommitted changes, so real-but-stranded work (committed locally but never pushed, or written but never committed) is visible in one command instead of manually `cd`-ing into each worktree. A PR with all-green CI can still be trivially green because only a plan/test-only commit ever reached origin — always check `gh pr diff --name-only` against the PR's stated scope, not just `statusCheckRollup`, before trusting it.

**Scripts:**
- `scripts/worktree-status.sh` — ahead/behind + dirty-state summary across all worktrees (see above).
- `scripts/pr-ready-if-green.sh <PR#>...` — for each PR, checks CI is fully green and, if so, marks it ready for review (`gh pr ready`) and posts a short confirmation comment. Never merges.
- `scripts/new-provenance-summary.sh <PR#> <issue#> [<base-ref>]` — scaffolds a `provenance/summaries/pr-<N>.ttl` file (prefixes, `PullRequest`/`AgentSession` triples, real timestamps from the branch's git log) with a `TODO` placeholder for the `summaryText`/`decisionPoint` prose (the PR's background, problem and design choices), which must still be written by hand per [`docs/plans/TRANSCRIPT_SUMMARY_GUIDELINES.md`](docs/plans/TRANSCRIPT_SUMMARY_GUIDELINES.md).
- `scripts/set-issue-status.sh <issue#> <Todo|"In Progress"|Review|Done>` — sets the Dagalog project's Status field via the Projects v2 GraphQL API (see [Issue Status workflow](#issue-status-workflow) for who sets which value).

There is no exception for "trivial" changes, including documentation-only ones: every change goes through worktree → branch → PR, no direct pushes to `main` (the ruleset rejects them too; see [Agent GitHub identity](#agent-github-identity)).

## Commands

```bash
# Build all workspace members
cargo build

# Run tests (all workspace members)
cargo test

# Run tests for a specific crate
cargo test -p dag-rdf
cargo test -p ingress

# Run a single test by name
cargo test test_add_and_get_resource

# Run the main binary
cargo run

# End-of-task quality checks (run before handing work back)
# These mirror the Rust jobs in .github/workflows/ci.yml (CI additionally runs provenance SHACL, Caddyfile validation and performance tests).
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --release
cargo check --workspace --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items
cargo audit

```

## Planning and protocol documents

- **`docs/architecture/PLAN.md`** — full implementation roadmap (phases 1–8, crate mapping from DagSemTools, suggested order)
- **`docs/architecture/PROTOCOLS.md`** — W3C protocol compliance reference (SPARQL 1.1 Protocol, Graph Store HTTP Protocol, Service Description, VoID, content negotiation, CORS)
- **`docs/plans/`** — feature area plans and known-issues tracking

## Architecture

Goal: fast RDF triplestore with native OWL-RL reasoning over datalog, JSON-LD 1.1 support, and a standards-compliant SPARQL HTTP endpoint.

```
dagalog (root binary + library)
├── ingress/             — RDF data types and vocabulary constants
├── dag_rdf/             — Graph element storage, quad indexing, Datastore
├── datalog/             — Datalog engine (rules, stratifier, reasoner)
├── owl_ontology/        — OWL 2 type hierarchy (axioms, ontology)
├── eli/                 — EL profile → datalog (ELI2RL)
├── owl2rl2datalog/      — OWL 2 RL → datalog (W3C spec §4.3)
├── rdf_owl_translator/  — RDF triples → OWL 2 axiom extraction
├── turtle/              — Turtle/TriG/N-Triples/N-Quads/RDF-XML parsers (oxttl/oxrdfxml)
├── jsonld_parser/       — JSON-LD 1.1 parser + serialiser (serde_json)
├── sparql_parser/       — SPARQL 1.2 SELECT parser (nom) + executor
├── datalog_parser/      — Datalog rules parser (nom)
├── sparql_endpoint/     — HTTP SPARQL endpoint (axum + tokio)
├── manchester_parser/   — OWL Manchester syntax parser (nom-based, `.omn` → `owl_ontology::Ontology`)
├── owl_functional_parser/ — OWL 2 Functional-Style Syntax parser (nom-based, `.ofn` → `owl_ontology::Ontology`)
├── owl_xml_parser/      — OWL 2 XML Serialization parser (roxmltree-based, `.owx`/`.owl` → `owl_ontology::Ontology`)
├── shacl/               — SHACL validation
├── rml/                 — RML mappings → Datastore (CSV/JSON/SQL sources: SQLite, Postgres, MS SQL)
├── ottr/                — OTTR template expansion
├── rdf_canon/           — RDF Dataset Canonicalization (RDFC-1.0/URDNA2015)
├── vqs_index/           — VQS productive-extension index
├── dagalog-kernel/      — Jupyter notebook kernel (`%%manchester`, `%%functional`, `%%owlxml` magics)
├── backlog/             — GitHub-backed loader for the dagalog-on-dagalog backlog mirror (#282)
└── backlog_endpoint/    — standalone HTTP dashboard over the repo's own `bl:`/`agp:` data
```

## Architecture decisions
Update this document if architecture changes. Update relevent elements in README.md. 

### `ingress` crate
Core RDF type hierarchy: `IriReference`, `RdfResource`, `RdfLiteral`, `GraphElement`, `PrefixDeclaration`, `OntologyVersion`. Also exports all RDF/RDFS/OWL/XSD namespace constants from `namespaces.rs`.

### `dag_rdf` crate
Storage layer on top of `ingress`:
- `GraphElementManager` — interning store: `GraphElement` → `GraphElementId` (`u32`). ID 0 is always the default graph (`urn:x-arq:DefaultGraph`), pre-populated on construction.
- `QuadTable` — multi-index store for quads with indexes by predicate, subject+predicate, object+predicate, graph ID, and full-quad dedup.
- `Datastore` — pairs two `QuadTable`s (`named_graphs` + `reified_triples`) with a `GraphElementManager`. The main data container passed through the whole pipeline.
- `query.rs` — `Term` (Resource/Variable) and `QuadPattern`, plus `get_default_graph_pattern()` helper.

### `turtle` crate
Wraps the Oxigraph-family streaming parsers (`oxttl`/`oxrdfxml`, both producing the shared `oxrdf` term model) and interns their output into a `Datastore` via hand-written `oxrdf`→`GraphElement` conversion helpers (`intern_subject`/`intern_named_node`/`intern_term`/`convert_literal`). Despite the crate name, it now covers five RDF serialization formats, not just Turtle: `parse_turtle`/`parse_turtle_with_base` (Turtle), `parse_trig` (TriG), `parse_ntriples` (N-Triples), `parse_nquads` (N-Quads), and `parse_rdfxml`/`parse_rdfxml_with_base` (RDF/XML, via `oxrdfxml` — [#750](https://github.com/daghovland/rdf-datalog/issues/750), part of epic [#240](https://github.com/daghovland/rdf-datalog/issues/240); see [`docs/plans/RDFXML_PARSER_PLAN.md`](docs/plans/RDFXML_PARSER_PLAN.md) for the rationale on why RDF/XML landed here rather than in a new sibling crate). All five share the same `oxrdf::{Triple, NamedOrBlankNode, Term, Literal}` shape, so RDF/XML needed no second term-model adapter. `serialize.rs` (re-exported from the crate root) covers the output direction for Turtle/TriG/N-Quads only — no RDF/XML serializer is currently planned (`oxrdfxml` has one, but nothing has asked for RDF/XML output yet). CLI/`sparql_endpoint` wiring for RDF/XML is tracked in [#751](https://github.com/daghovland/rdf-datalog/issues/751); it imports from `turtle::parse_rdfxml`/`parse_rdfxml_with_base`.

### `datalog` crate
Datalog evaluation engine:
- `types.rs` — `Rule`, `RuleHead`, `RuleAtom`, `Substitution`, `QuadWildcard`, `PartialRule`
- `datalog.rs` — `evaluate_pattern`, substitution building, `apply_substitution_quad`, wildcard expansion
- `unification.rs` — `quad_patterns_unifiable`, `PatternEdge`, `depending_rules`, `intentional_rules`
- `stratifier.rs` — `RulePartitioner`: topological sort with negation cycle detection (Kahn's algorithm)
- `reasoner.rs` — `DatalogProgram` (naive forward-chaining materialisation), `evaluate_rules(rules, datastore)`
- `incremental.rs` — `IncrementalReasoner` (incremental materialisation)

### `owl_ontology` crate
Pure OWL 2 data types: `ClassExpression`, `ObjectPropertyExpression`, `DataRange`, `Axiom` (and all variants), `Ontology`, `OntologyDocument`. No logic, just the type hierarchy from the W3C OWL 2 spec.

### `eli` + `owl2rl2datalog` crates
Two-stage OWL → datalog translation:
1. `eli`: ELI class axioms → normalized `Formula`s → datalog `Rule`s (via `eli_axiom_extractor` + `generate_tbox_rl`)
2. `owl2rl2datalog`: full OWL 2 RL ontology → `Vec<Rule>` via `owl2datalog(resources, ontology)`. ABox `Assertion` axioms (from frame-based syntaxes like Manchester, which have no RDF-quad stage) are materialised into `Datastore` quads by `assert_abox(datastore, ontology)` (module `abox`) — the ground-triple counterpart to `owl2datalog`'s rule compilation. Non-atomic class/property expressions in assertions are skipped with a `log::warn!`. Anonymous individuals are interned via `GraphElementManager::get_or_create_named_anon_resource`, keyed by a namespaced string derived from the parser-assigned id, so they draw from the same monotonic blank-node counter as RDF-ingested blank nodes and can never numerically collide with them ([#183](https://github.com/daghovland/rdf-datalog/issues/183)). `.omn` is wired into the CLI (`dagalog::load_file`/`apply_ontologies`) and the `dagalog-kernel` notebook kernel (`%%manchester <path>`) — see [#161](https://github.com/daghovland/rdf-datalog/issues/161). Graph Store Protocol content negotiation for Manchester Syntax is deferred to [#291](https://github.com/daghovland/rdf-datalog/issues/291).

### `jsonld_parser` crate
JSON-LD 1.1 parser (`parse_jsonld`) and serialiser (`serialize_jsonld`, `serialize_jsonld_expanded`, `serialize_jsonld_flattened`). Uses `serde_json` for JSON handling. The parser populates a `Datastore` directly; the serialiser reads all quads back and emits expanded JSON-LD value objects. Context processing supports: term mappings, prefixes, `@vocab`, `@base`, `@language`, compact IRIs, `@type` coercion, all container types, `@reverse`, `@included`, `@nest`, keyword aliasing, property-scoped and type-scoped contexts.

### `sparql_parser` crate
nom-based SPARQL 1.2 parser and in-memory executor. Supports: `SELECT`, `DESCRIBE`, `ASK`, `CONSTRUCT`; basic graph patterns, `FILTER`, `OPTIONAL`, `UNION`, `GRAPH`, `BIND`, `VALUES`, `DISTINCT`, `LIMIT`, `OFFSET`, `SELECT *`; property paths; aggregates (`GROUP BY`, `HAVING`, `COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `SAMPLE`, `GROUP_CONCAT`); `FROM`/`FROM NAMED`. `BASE <iri>` directive parsing and relative-IRI resolution (RFC 3986, via `oxiri`) are supported: `ParserContext::base` holds the effective base (caller-supplied default, overridable by an in-query `BASE`); with no base at all, relative IRIs are kept verbatim rather than erroring, matching pre-existing behavior relied on by some W3C suite fixtures. See [#217](https://github.com/daghovland/rdf-datalog/issues/217).

### `sparql_endpoint` crate
`axum`-based HTTP server exposing SPARQL 1.1 Protocol endpoints (`GET /sparql`, `POST /sparql`), Service Description, content negotiation, and CORS. State is `AppState`: the default `Arc<RwLock<Datastore>>` (`"ds"`), a `DatasetRegistry` of named datasets, `Config`, and an OIDC JWKS cache.

### `manchester_parser` crate
nom-based OWL 2 Manchester Syntax (`.omn`) parser producing an `owl_ontology::Ontology`. Covers ontology headers/prefixes/imports, entity frames (`Class:`, `ObjectProperty:`, `DataProperty:`, `Individual:`, `AnnotationProperty:`, `Datatype:`), common class expressions/restrictions, the `Class:` frame's `DisjointUnionOf:` and `HasKey:` sections, the `ObjectProperty:` frame's `SubPropertyChain:` section (property chains), the full compound `dataRange` grammar (`and`/`or`/`not`, `DataOneOf`, `DatatypeRestriction` facets — [#501](https://github.com/daghovland/rdf-datalog/issues/501)), the `Datatype:` frame's `EquivalentTo:` section built on that same `dataRange` grammar ([#502](https://github.com/daghovland/rdf-datalog/issues/502)), and SWRL `Rule:` frames (held on `Ontology.rules: Vec<SwrlRule>`, separate from `Axiom` since SWRL is a distinct W3C submission from OWL 2). See [`docs/plans/MANCHESTER_SYNTAX_PLAN.md`](docs/plans/MANCHESTER_SYNTAX_PLAN.md) for the exact grammar subset in scope — every grammar production originally deferred by umbrella issue [#157](https://github.com/daghovland/rdf-datalog/issues/157) is now supported.

### `owl_functional_parser` crate
nom-based [OWL 2 Functional-Style Syntax](https://www.w3.org/TR/owl2-syntax/) (`.ofn`) parser producing an `owl_ontology::Ontology` — the same target type `manchester_parser` produces, so downstream consumers (`owl2datalog`, reasoning) work unchanged regardless of concrete syntax. Because every Functional-Style Syntax production is an unambiguous `Keyword(args...)` s-expression (no precedence-climbing ladder like Manchester's `description`/`conjunction`/`primary`), this crate covers a materially larger fraction of the OWL 2 type model than Manchester's initial landing: all declarations, the full `ClassExpression`/`DataRange`/`ObjectPropertyExpression` grammars (including `ObjectPropertyChain`, `HasKey`, and compound data ranges), every class/object-property/data-property axiom keyword, `DatatypeDefinition`, and all seven ABox assertion forms. See [`docs/plans/OWL_FUNCTIONAL_SYNTAX_PARSER_PLAN.md`](docs/plans/OWL_FUNCTIONAL_SYNTAX_PARSER_PLAN.md) for the exact grammar subset, phase breakdown, and a remaining type-model limitation worth knowing: `AnnotationAssertion`'s subject/value are lowered to `ingress::GraphElement` (the type that axiom's fields actually carry) rather than a dedicated IRI/individual enum. (The other limitation noted there originally — `ObjectPropertyDomain`/`ObjectPropertyRange` axiom annotations being dropped — was resolved by [#588](https://github.com/daghovland/rdf-datalog/issues/588), which added the missing `Vec<Annotation>` slot to `owl_ontology::ObjectPropertyAxiom`.) SWRL `DLSafeRule(...)` parsing ([#625](https://github.com/daghovland/rdf-datalog/issues/625)) — a convention from the OWL API/Protégé, not part of the W3C OWL 2 Functional-Style Syntax spec itself — reuses the `owl_ontology::SwrlRule`/`Atom`/`AtomArg` types [#498](https://github.com/daghovland/rdf-datalog/issues/498) (PR #636) added for `manchester_parser`'s `Rule:` frames, plus three new `Atom` variants (`DataRangeAtom`, `SameIndividualAtom`, `DifferentIndividualsAtom`) for atom kinds Manchester's concrete syntax can't reach at all; `ObjectPropertyAtom(ObjectInverseOf(P), x, y)` is represented by swapping the arguments onto `P` rather than a new type. See `docs/plans/OWL_FUNCTIONAL_SYNTAX_PARSER_PLAN.md`'s "SWRL `DLSafeRule(...)` (#625)" section. CLI/notebook-kernel wiring (mirroring Manchester's `.omn` support, [#161](https://github.com/daghovland/rdf-datalog/issues/161)) landed in [#633](https://github.com/daghovland/rdf-datalog/issues/633): `dagalog::load_file`/`apply_ontologies` recognize `.ofn` the same way they do `.omn` (ABox-only vs. ABox+TBox-reasoned, respectively), and the `dagalog-kernel` notebook kernel gained a `%%functional <path>` magic (`dagalog-kernel/src/cell/functional.rs`) mirroring `%%manchester`. The crate also exports `owl_functional_parser::serialize`, the reverse direction ([#181](https://github.com/daghovland/rdf-datalog/issues/181)): unlike `manchester_parser::serialize`, it has no frame-grouping pass, since Functional-Style Syntax is axiom-per-axiom, not frame-per-entity — every `Axiom` maps to exactly one `Keyword(...)` line, emitted in `ontology.axioms` order.

### `owl_xml_parser` crate
[roxmltree](https://docs.rs/roxmltree)-based [OWL 2 XML Serialization](https://www.w3.org/TR/owl2-xml-serialization/) (`.owx`/`.owl`) parser producing an `owl_ontology::Ontology`, the same target type as `manchester_parser`/`owl_functional_parser`. It uses roxmltree's read-only DOM because OWL/XML's nested class-expression elements suit recursive descent over `Node::children()` (rationale: [`docs/plans/OWL_XML_PLAN.md`](docs/plans/OWL_XML_PLAN.md)). Covers the ontology header, prefixes, imports, declarations, class expressions and data ranges, class/object-property/data-property axioms, `HasKey`, `DatatypeDefinition`, ABox assertions, annotation axioms, anonymous individuals (`nodeID` resolved via a per-document label→id map on `iri::Prefixes`), and axiom annotations including nested meta-annotations. Unlike Functional-Style Syntax, `cardinality` is an XML attribute, and every production has its own element tag, so no lookahead is needed. CLI: `dagalog::load_file`/`apply_ontologies` accept `.owx` always and `.owl` only when `owl_xml_parser::looks_like_owl_xml` finds an `<Ontology>` root (this repo's `tests/testdata/*.owl` fixtures are Turtle). Notebook kernel: `%%owlxml <path>` (`dagalog-kernel/src/cell/owl_xml.rs`). Parsing only; no serializer. Issues: [#605](https://github.com/daghovland/rdf-datalog/issues/605)–[#609](https://github.com/daghovland/rdf-datalog/issues/609), [#694](https://github.com/daghovland/rdf-datalog/issues/694), [#710](https://github.com/daghovland/rdf-datalog/issues/710).

### Key design pattern
All graph elements are interned through `GraphElementManager`: store a `GraphElement` → get back a `GraphElementId` (`u32`). Triples and Quads only hold IDs. Resolve IDs back to values via `get_graph_element` / `get_resource_triple` / `get_resource_quad`.

## Integration tests

The test suite is the best reference for what actually works. Root-crate integration tests in `tests/` (each crate also has its own `<crate>/tests/`):

| Test file | Coverage |
|---|---|
| **Core pipeline** | |
| `tests/readme_examples.rs` | Every code example in `README.md` |
| `tests/api_integration.rs` | Turtle parsing, SPARQL SELECT, Datalog reasoning (ported from DagSemTools) |
| `tests/cli_integration.rs` | The `dagalog` library pipeline (`load_file`, ontology application) end to end |
| `tests/datalog_integration.rs` | Datalog rule parsing and evaluation |
| `tests/network_policy.rs` | `NetworkPolicy` (#118) |
| **OWL** | |
| `tests/owl_integration.rs` | OWL ontology loading, OWL-RL reasoning (ported from DagSemTools) |
| `tests/owl_to_rdf_integration.rs` | General OWL 2 → RDF structural mapping, end to end |
| `tests/manchester_owl_reasoning.rs` | Reasoning over an ontology parsed from Manchester Syntax |
| `tests/manchester_roundtrip.rs` | Manchester Syntax parse → serialize → parse fidelity |
| `tests/cross_syntax_roundtrip.rs` | Functional-Style ↔ Manchester ↔ RDF round-trips (#749) |
| `tests/real_world_ontologies.rs` | Vendored real-world W3C ontologies parse and load |
| **SPARQL and query planning** | |
| `tests/sparql12_suite.rs` | SPARQL 1.2 spec conformance (§2–§15) |
| `tests/w3c_sparql11_suite.rs` | W3C SPARQL 1.1 conformance suite |
| `tests/semijoin_reorder.rs` | Correctness guard for component reordering / semi-join pushdown across `UNION` (#38) |
| `tests/join_reorder_benchmark.rs` | Cyclic/star BGP join-reordering benchmark (#507; mostly ignored) |
| `tests/dblp_correctness.rs` | 105-query DBLP benchmark, correctness smoke test (partly ignored) |
| `tests/dblp_benchmark.rs` | Same DBLP suite as a performance diagnostic (ignored) |
| `tests/serve_rules_unification.rs` | Regression for #319 (rules loaded at serve time) |
| **RDF formats and conformance** | |
| `tests/jsonld_suite.rs` | JSON-LD 1.1 spec examples (§3–§5), serialisation, round-trips |
| `tests/w3c_rdf_conformance.rs` | W3C RDF 1.1 parser conformance suites |
| `tests/w3c_rdf12_conformance.rs` | W3C RDF 1.2 conformance suites (some ignored, #149) |
| **SHACL and RML** | |
| `tests/shacl_suite.rs` | SHACL validation |
| `tests/w3c_shacl_suite.rs` | W3C SHACL 1.0 conformance suite |
| `tests/rml_integration.rs` | `rml` crate wired into the pipeline |
| `tests/rml_json_integration.rs` | RML with JSON sources |
| `tests/rml_xml_integration.rs` | RML with XML sources |
| **Backlog and provenance (dagalog-on-dagalog)** | |
| `tests/backlog_ontology.rs` | Backlog vocabulary and SHACL shapes |
| `tests/backlog_queries.rs` | Backlog SPARQL query library |
| `tests/agentprov_ontology.rs` | Agent-provenance / transcript-summary vocabulary |
| `tests/provenance_queries.rs` | Every `provenance/summaries/*.ttl` SHACL-validated; provenance queries |
| `tests/serve_backlog_provenance.rs` | `scripts/serve-backlog.sh` combines backlog + provenance into one dataset (#356) |
| `tests/regenerate_production_dataset.rs` | `scripts/regenerate-production-dataset.sh` yields one loadable Turtle file (#565) |
| **Performance** | |
| `tests/performance.rs` | Large-ontology smoke tests (ignored by default; require download) |
