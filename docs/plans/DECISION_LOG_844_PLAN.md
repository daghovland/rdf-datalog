# Decision log (#844)

Issue: [#844](https://github.com/daghovland/rdf-datalog/issues/844), part of
the agent-provenance epic [#306](https://github.com/daghovland/rdf-datalog/issues/306).

A short, append-only log of numbered one-sentence decisions, stored as RDF
next to the backlog/provenance data so agents can search it before they
start work. The one hard rule is that decisions must not contradict each
other. A decision changes only when a new decision `bl:supersedes` it, and
only Dag can approve a supersession.

The modeling choices (and why they differ in places from the issue's first
sketch) are written up in
[`backlog/ontology/MODELING_NOTES.md`](../../backlog/ontology/MODELING_NOTES.md),
section "`bl:Decision`: the decision log (#844)". This document covers what
gets built and how it is tested.

## Storage

- One file per decision: `backlog/decisions/decision-<N>.ttl`. Separate files
  avoid merge conflicts between concurrent worktrees, the same reason
  `provenance/summaries/pr-<N>.ttl` is split per PR.
- Subject IRI `https://dagalog.no/id/decision/<N>`, the first real use of
  the `/id/*` slash-URI scheme from
  [#493](https://github.com/daghovland/rdf-datalog/issues/493)/[#566](https://github.com/daghovland/rdf-datalog/issues/566).
- The file name number, the IRI number, and `bl:decisionNumber` must all
  agree. A Rust test checks this.

## Vocabulary (`backlog/ontology/vocabulary.ttl`)

| Term | Kind | Notes |
|---|---|---|
| `bl:Decision` | class | `rdfs:subClassOf prov:Entity`. Not a `bl:WorkItem`. Added to both `owl:AllDisjointClasses` groups. |
| `bl:decisionNumber` | datatype property, `xsd:integer` | A separate property from `bl:number`, whose domain is `bl:WorkItem`. |
| `bl:decisionText` | datatype property, `xsd:string` | `rdfs:subPropertyOf dcterms:description`. The decision itself, in one sentence. |
| `bl:decidedAt` | datatype property, `xsd:dateTime` | `rdfs:subPropertyOf prov:generatedAtTime`. Same convention as `bl:createdAt` (#379/PR #394). |
| `bl:decisionRelatesTo` | object property, range `bl:WorkItem` | Optional. Points at the issue/PR by its GitHub IRI only. |
| `bl:supersedes` | object property, `bl:Decision` to `bl:Decision` | `rdfs:subPropertyOf dcterms:replaces`. The only way to change a decision. |

Who decided is recorded with `prov:wasAttributedTo`, pointing at a
`prov:Person` (Dag) or a `prov:SoftwareAgent`. The convention is the one
`agentprov-vocabulary.ttl` already uses. A decision logged during an agent
session may also carry `prov:wasGeneratedBy <agp:AgentSession>`.

Whether a decision is active is derived, not stored: it is active if no
other decision `bl:supersedes` it.

## Shapes (`backlog/ontology/shapes.ttl`)

`bl:DecisionShape` (target class `bl:Decision`):

- exactly one `bl:decisionNumber`, `xsd:integer`, at least 1
- exactly one `bl:decisionText`, 10 to 300 characters
- exactly one `bl:decidedAt`, `xsd:dateTime`
- exactly one `prov:wasAttributedTo`, an IRI
- `bl:supersedes` values must be `sh:class bl:Decision`
- `bl:decisionRelatesTo` values must be IRIs
- a `sh:sparql` constraint: no other `bl:Decision` may share this one's
  `bl:decisionNumber`

`bl:SupersedingDecisionByPersonShape`: a decision that carries
`bl:supersedes` must be attributed to a `prov:Person`. This is the
mechanical half of "superseding needs Dag". The rest of that rule is
procedural; see CLAUDE.md step 2b.

## Validation model

Decision files reference each other through `bl:supersedes`, and number
uniqueness can only be seen across files. So the decision corpus is
SHACL-validated as **one merged graph** (vocabulary, shapes, and every
`backlog/decisions/*.ttl`). This differs on purpose from the per-file
validation of `provenance/summaries/`. Each file is also parse-checked on
its own.

## Queries (`provenance/queries/`)

- `decision_search.sparql`: case-insensitive substring match on
  `bl:decisionText`, through a single-line `VALUES ?keyword { "..." }` so
  `run.sh`'s substitution works. Returns the number, text, `decidedAt`, and
  which decision supersedes it, if any.
- `all_active_decisions.sparql`: every decision that no other decision
  supersedes, ordered by number.
- `run.sh` always loads `backlog/decisions/*.ttl` (and the decision IRIs'
  vocabulary) in addition to the summaries.

## Tests (`tests/provenance_queries.rs`)

1. Every `backlog/decisions/*.ttl` parses.
2. The merged decision corpus conforms to the shapes.
3. The file name number, the IRI number, and `bl:decisionNumber` agree.
4. `decision_search` finds a seeded decision by a keyword in the wrong case.
5. `all_active_decisions` leaves out a superseded decision. This uses an
   inline fixture pair, because the real log must not contain fake
   supersessions.
6. `decision_search` reports the superseding decision for a superseded one
   (same fixture).
7. Malformed decisions fail validation, each in isolation: missing text,
   text that is too long, a duplicate number, a `bl:supersedes` target that
   is not a decision, and a supersession attributed to a software agent.
8. Both new queries are added to `all_queries_run_without_error`.

## Seed decisions

1. `rml` stays synchronous. The MS SQL Server source bridges the async
   `tiberius` driver locally (#845, PR #852). Decided by Dag.
2. MS SQL Server integration test runs against an Azure SQL Edge CI service
   container. Integration tests should be few, high-level, and read like a
   specification (#847). Decided by Dag.
3. Azure AD authentication for MS SQL Server uses Workload Identity
   Federation, not a client secret (#846). Decided by Dag.
4. A malformed OWL class expression is rejected by default instead of being
   replaced by `owl:Thing` (#426, PR #835). Decided by Dag.
5. Caddyfile Validate CI pulls `caddy:2-alpine` from the AWS ECR Public
   mirror (#838, PR #842). Decided by an agent.
