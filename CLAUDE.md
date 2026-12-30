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
2b. **Check accumulated provenance and the decision log** before delegating: follow the `provenance-check` skill (`.claude/skills/provenance-check/SKILL.md`; read the file if the skill isn't listed). This step, the `## Prior provenance checked` PR section and the step 6b summary apply only to **implementation** work (code changes); PRs that only change documentation, the workflow or instructions, or tests skip all three. The skill has the query commands, the required PR trace format and how to log a decision.

   If what you are about to do would contradict or change an existing **active** decision, stop and ask Dag. Do not add a decision that disagrees with an active one, and do not add a `bl:supersedes` link yourself without his say-so. Never edit a committed decision file; supersede it instead.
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

Standard cargo commands work as usual. End-of-task quality checks (run before handing work back) mirror the Rust jobs in `.github/workflows/ci.yml`; CI additionally runs provenance SHACL, Caddyfile validation and performance tests.

```bash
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

Goal: fast RDF triplestore with native OWL-RL reasoning over datalog, JSON-LD 1.1 support, and a standards-compliant SPARQL HTTP endpoint. `Cargo.toml` lists the workspace crates; each crate's `src/lib.rs` and its plan under `docs/plans/` describe it.

Update this document if architecture changes. Update relevant elements in README.md.

What the code doesn't make obvious:

- **Interning:** all graph elements go through `GraphElementManager` (`GraphElement` → `GraphElementId`, a `u32`). Triples and quads hold only IDs. ID 0 is always the default graph (`urn:x-arq:DefaultGraph`).
- **Blank nodes:** intern anonymous individuals via `GraphElementManager::get_or_create_named_anon_resource`, so they share the RDF blank-node counter and can't collide with ingested blank nodes ([#183](https://github.com/daghovland/rdf-datalog/issues/183)).
- **ABox axioms** from frame-based syntaxes have no RDF-quad stage: `owl2rl2datalog::assert_abox` materialises them, `owl2datalog` compiles only rules. Non-atomic class/property expressions in assertions are skipped with a `log::warn!`.
- **`turtle` crate** covers Turtle, TriG, N-Triples, N-Quads and RDF/XML despite its name ([why](docs/plans/RDFXML_PARSER_PLAN.md)). There is no RDF/XML serializer.
- **`.owl` files** are content-sniffed: they are OWL/XML only when `owl_xml_parser::looks_like_owl_xml` finds an `<Ontology>` root. This repo's `tests/testdata/*.owl` fixtures are Turtle.
- **SPARQL relative IRIs** with no base are kept verbatim rather than erroring; some W3C suite fixtures rely on this ([#217](https://github.com/daghovland/rdf-datalog/issues/217)).
- **SWRL rules** live in `Ontology.rules`, not in `Axiom`, since SWRL is a separate W3C submission. `ObjectPropertyAtom(ObjectInverseOf(P), x, y)` is represented by swapping the arguments onto `P`.
- **`AnnotationAssertion`** subject/value are lowered to `ingress::GraphElement`, not a dedicated IRI/individual enum.
- **OWL syntax parsers** all produce `owl_ontology::Ontology`. Supported grammar subsets: [Manchester](docs/plans/MANCHESTER_SYNTAX_PLAN.md), [Functional-Style](docs/plans/OWL_FUNCTIONAL_SYNTAX_PARSER_PLAN.md), [OWL/XML](docs/plans/OWL_XML_PLAN.md) (parsing only). Graph Store content negotiation for Manchester is deferred to [#291](https://github.com/daghovland/rdf-datalog/issues/291).

## Integration tests

The test suite is the best reference for what actually works. Root-crate integration tests are in `tests/`, and each file's `//!` header says what it covers; each crate also has its own `<crate>/tests/`. `tests/readme_examples.rs` runs every code example in `README.md`, so update both together. Performance and DBLP benchmark tests are ignored by default; `tests/performance.rs` needs a download.
