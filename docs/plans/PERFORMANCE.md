# Performance & Memory Analysis

This document tracks the performance bottlenecks identified in the dagalog pipeline and the
ongoing work to address them. It is updated as each improvement is implemented.

## Background

The Gene Ontology test (`go.ttl`, ~89 MB, ~1.7 M triples) consumes all available memory before
completing. The full OWL-RL pipeline runs across five stages:

| Stage | Input → Output | Typical cost (IMF, ~1400 triples) |
|---|---|---|
| Turtle parse | File → Datastore quads | 27 ms |
| RDF → OWL translation | Quads → Axiom structs | 2 ms |
| OWL → Datalog rules | Axioms → Vec\<Rule\> | 2 ms |
| Datalog materialisation | Rules + facts → new quads | 2015 ms |
| SPARQL query | Quads → result rows | 0 ms |

The IMF ontology (~1400 triples, ~295 rules) is manageable. The Gene Ontology is expected to
have ~1.7 M triples and generate 50 k–500 k rules, making the materialisation step infeasible
with the current naive algorithm.

### Gene Ontology end-to-end timing (post B1–B10, release build)

```
Turtle parse                    2521 ms   (+530 MB RSS)
RDF → OWL translation            839 ms   (+298 MB RSS)
OWL → Datalog rules              306 ms   (+1 MB RSS)
Stratification (pure-positive)   165 ms   (+0 MB RSS)
DatalogProgram::new (rule_map)   587 ms   (+340 MB RSS)
Datalog materialisation         7214 ms   (0 inferences — correct, no individuals)
SPARQL subClassOf (LIMIT 1000)    82 ms
──────────────────────────────────────────
TOTAL                           11053 ms   ~1172 MB peak RSS
```

The pipeline completes successfully. The 0 inferences is correct behaviour: the GO is a pure
TBox (class hierarchy with no ABox individuals), and the generated rules are instance-level
rules of the form `(?x, type, Parent) :- (?x, type, Child)`. SPARQL queries correctly return
results from the parsed TBox triples.

---

## Measured baselines, November 2026

These are manual measurements for later runs to compare against. Follow-up work:
[#778](https://github.com/daghovland/rdf-datalog/issues/778),
[#820](https://github.com/daghovland/rdf-datalog/issues/820),
[#821](https://github.com/daghovland/rdf-datalog/issues/821),
[#822](https://github.com/daghovland/rdf-datalog/issues/822),
[#823](https://github.com/daghovland/rdf-datalog/issues/823).

**Machine:** ThinkPad X1 Extreme, 2nd gen (Intel Core i7-9750H, 6 cores / 12 threads,
~45 GiB RAM), Linux, on mains power (governor `powersave`, energy preference
`balance_performance`, platform profile `balanced`, TLP installed), 30 November 2026.
**Build:** `--release`, one test per process, `--test-threads=1`.
**Input:** a local `go.ttl` (95,082,995 bytes; 1,445,043 triples, 292,354 axioms,
83,026 rules) and `wikidata-sample.nt` (1,195,131,573 bytes). The local `go.ttl` is
**not** the dated release that CI pins, so its counts differ from CI's.

### Current main (`a54bcf7`), five consecutive runs of each test

| Test | Median | Range | Peak RSS (whole process) |
|---|---|---|---|
| `gene_ontology_full_pipeline` | 11.80 s | 11.33–11.95 s | 1,020,016–1,035,572 KB |
| `wikidata_parse_only` (9,985,869 triples) | 31.0 s (~322k triples/s) | 30.1–32.1 s | ~3.94 million KB |

Peak RSS is from `/usr/bin/time -f %M`. The load average was high when this batch
started (just after a release build).

### Three commits compared, five alternating rounds

Run later the same day, in the order `c975d2d`, `4076b2a`, `a54bcf7` in each round
(1-minute load average 2.2–3.3). `gene_ontology_full_pipeline`, median per stage in ms:

| Commit | Parse | RDF→OWL | Rules | Materialisation | Total |
|---|---|---|---|---|---|
| `c975d2d` (2026-06-01) | 3875 | 791 | 312 | 7037 | 12240 |
| `4076b2a` | 3940 | 843 | 426 | 7025 | 12261 |
| `a54bcf7` | 3927 | 1227 | 429 | 5611 | 11239 |

Totals per round, in ms (medians of stages need not add up to the median total):

| Commit | 1 | 2 | 3 | 4 | 5 |
|---|---|---|---|---|---|
| `c975d2d` | 12039 | 12349 | 12778 | 12107 | 12240 |
| `4076b2a` | 12735 | 11977 | 12338 | 12261 | 12141 |
| `a54bcf7` | 11462 | 11670 | 11092 | 11110 | 11239 |

- `c975d2d` and `4076b2a` have practically equal totals.
- Materialisation is faster on `a54bcf7`; RDF→OWL translation is slower
  ([#823](https://github.com/daghovland/rdf-datalog/issues/823)). The total alone hides this.
- `c975d2d` is the earliest commit near the B10 record below that was found to build
  (`8e8069a` and `7639870` reference files that were never committed). The machine and
  input behind that record are not stated, so it is not directly comparable.

### Other observations (not controlled comparisons)

- **Earlier ThinkPad runs, 8 November 2026:** single runs gave 22.8 s for `4076b2a`,
  and 14.8 s for `c975d2d` in a separate session. The difference did not reproduce in
  the alternating rounds above. Power state and load were not recorded; they are a
  suspected, unverified cause.
- **Debug build with all tests in parallel:** the GO pipeline took 122 s, and RSS
  figures are unusable because the tests share one process.
- **Mac (model and commit not recorded), 8 November 2026,** one run each, release and
  serial ([#779](https://github.com/daghovland/rdf-datalog/issues/779)): GO total
  4.5 s with the same triple, axiom and rule counts as the local input; Wikidata parse
  12.4 s (9,985,700 triples, ~804k triples/s).
- **GitHub CI, 15–29 November 2026,** 26 successful jobs including PR branches: GO
  pipeline total 10.0–17.2 s on the pinned 2026-06-19 release (at `b99d0a3`: 1,444,892
  triples, 292,825 axioms, 83,456 rules). In these jobs the Gene Ontology tests ran
  in parallel, so do not compare them with later, serial CI timings. The job now runs
  them with `--test-threads=1` and writes runner CPU info and timings to the job
  summary ([#820](https://github.com/daghovland/rdf-datalog/issues/820)). Unlike the
  local runs above, each CI test step is still one process for all its tests.

### RDF→OWL meta-annotation lookup, `f280051` against `efd81f4` ([#823](https://github.com/daghovland/rdf-datalog/issues/823))

`rdf2owl` looked up meta-annotations by scanning every `owl:annotatedSource`
reification per annotation triple (3,757,783 candidates on GO, none matching).
`efd81f4` indexes the `owl:Annotation` nodes once instead; see
[RDF2OWL_META_ANNOTATION_PERF_823_PLAN.md](RDF2OWL_META_ANNOTATION_PERF_823_PLAN.md).

**Conditions: not the mains-power setup used above.** ThinkPad X1 Extreme, on
**battery** (`AC/online`=0 in all 28 runs; the 25 minutes spent waiting for mains
did not help), governor `powersave`, 1-minute load 1.3–1.9. Release, one process
per run, `--test-threads=1`, local `go.ttl`, separate target dir per commit, 14
alternating rounds (base first). Counts identical in every run: 1,445,043 triples,
292,354 axioms, 83,026 rules. Median per stage in ms (range):

| Commit | Parse | RDF→OWL | Rules | Materialisation | Total |
|---|---|---|---|---|---|
| `f280051` (before) | 4115 (3763–4726) | 1374 (1115–1842) | 469 (407–556) | 5718 (5365–6123) | 11778 (10883–12805) |
| `efd81f4` (index) | 4220 (3846–5283) | 1002 (869–1279) | 480 (430–534) | 5652 (5268–6381) | 11402 (10473–13182) |

RDF→OWL is 372 ms (27%) lower; the other stages overlap. The absolute numbers are
slower than the mains runs above and the ranges are wide, so only the difference is
informative. A rerun on mains is needed before comparing with the table of three
commits above.

### OWL→Datalog rule generation, `c975d2d` to `4076b2a` ([#830](https://github.com/daghovland/rdf-datalog/issues/830))

The slower rule generation in the three-commit table above comes from one commit,
`67a1413` (the fix for [#81](https://github.com/daghovland/rdf-datalog/issues/81)), and is
the cost of translating axioms that were previously misread.

**Conditions:** same ThinkPad, 24 December 2026, on mains power, 1-minute load 1.4–3.8,
release, five alternating rounds, local `go.ttl`. Measured with a small throwaway program
that parses, runs `rdf2owl` and times the first `owl2datalog` call, not with
`gene_ontology_full_pipeline`, so absolute values differ from the table above. Median in ms
(range):

| Commit | Rule generation | of which sort + dedup | Rules before dedup | Rules after dedup |
|---|---|---|---|---|
| `c975d2d` | 260 (254–270) | 59 | 117,769 | 99,650 |
| `53b4d49` (parent of `67a1413`) | 265 (263–271) | 60 | 117,769 | 99,650 |
| `67a1413` | 370 (360–382) | 77 | 145,588 | 82,997 |
| `4076b2a` | 367 (358–379) | 76 | 145,617 | 83,026 |

- Before `67a1413`, a restriction inside an `owl:intersectionOf` was read as `owl:Thing`.
  Gene Ontology has 9,277 axioms that equate a named class with an intersection, 9,273 of
  them with one or more `∃R.C` members (`A ≡ B ⊓ ∃R.C`). Reading them correctly takes them
  from 27,920 to 55,739 rules before dedup, which is the whole increase at `67a1413`, and
  from 27 ms to 112 ms (one run each, `53b4d49` and `18ac30b`). The other axiom kinds cost
  about the same as before.
- The rule count after dedup is lower although more rules are generated, so it does not
  show this change on its own.
- Not the cause: cloning the axioms in `Ontology::all_axioms` (about 45 ms on both ends of
  the range) and the size of `RuleAtom` (104 bytes on both).

### Comparing a later run

1. Check mains power and that the machine is otherwise idle.
2. Record commit, machine, input file (size and counts) and number of runs.
3. Run at least five times and report median and range, per stage as well as total.
4. To compare two commits, build both first and alternate them in one session. Do not
   rely on single runs from different sessions.

---

## Bottlenecks (root-cause analysis)

### B1 — Naive forward-chaining rescans the full store every iteration (CRITICAL)

**File:** `datalog/src/reasoner.rs:79`

```rust
let quads: Vec<dag_rdf::Quad> = named_graphs.get_all_quads().collect(); // snapshot entire store
```

Every fixpoint iteration allocates and scans the entire quad store, including quads that
triggered inferences in previous iterations. For OWL-RL with long reasoning chains (10–30
iterations are typical), this means 10–30 full-store allocations. At 1.7 M quads × 100 bytes
each × 30 iterations, the cumulative allocation alone exceeds 5 GB.

**Fix:** Semi-naive evaluation — track the `delta` (quads newly added since the last
iteration) and only trigger rules on those. Joins against non-triggering atoms still use the
full indexed store.

**Status: DONE** (see §Implementation log)

---

### B2 — Dead `triple_index` field in QuadTable (LOW, quick win)

**File:** `dag_rdf/src/quadtable.rs:16`

```rust
pub triple_index: HashMap<Triple, QuadListIndex>,  // always HashMap::new(), never written
```

The field is declared and initialized but `add_quad` never writes to it. It is dead code that
adds confusion. Memory impact is negligible (empty HashMap), but removing it reduces noise.

**Fix:** Delete the field and its initializer.

**Status: DONE**

---

### B3 — `four_keys_index` used as a set but typed as a map (LOW, quick win)

**File:** `dag_rdf/src/quadtable.rs:15`

```rust
pub four_keys_index: HashMap<Quad, QuadListIndex>,
```

Only `contains_key` is ever called on this map; the stored `QuadListIndex` value is never
retrieved. Replacing it with `HashSet<Quad>` saves 4–8 bytes per entry (no value storage),
clarifies intent, and allows using a faster hash-set implementation in the future.

**Fix:** Change type to `HashSet<Quad>`, update insertion and lookup.

**Status: DONE**

---

### B4 — Duplicate rules generated by OWL → Datalog translation (MEDIUM)

**File:** `eli/src/eli2rl.rs:277–285`

The ELI translation expands `(subclass_disjunction × superclass_conjunction)` into individual
rules. For broad class hierarchies, multiple OWL axioms produce identical Datalog rules. These
duplicates inflate the `rule_map` and cause redundant substitution computation per inferred
quad.

**Fix:** Sort-and-dedup the `Vec<Rule>` produced by `owl2datalog` before passing it to
`evaluate_rules`. `Rule` already derives `Hash + Eq + Ord`.

**Status: DONE**

---

### B5 — Full-quad scan for axiom extraction in RDF → OWL translation (HIGH)

**Original diagnosis corrected:** The initial plan described six "full scans" in
`OntologyDeclarations::build()`. On investigation, all six `build_*_declarations()` calls use
indexed lookups (`get_triples_with_object_predicate`) which are already O(matching triples),
not O(total triples). They are not a bottleneck.

The real full scan was in `rdf2owl()` itself:

```rust
// OLD — iterates all 1.7 M quads:
datastore.named_graphs.get_all_quads()
    .filter(|q| q.triple_id == DEFAULT_GRAPH_ELEMENT_ID)
    .filter_map(|q| extract_axiom(...))
```

`extract_axiom` additionally did O(len_IRI) string comparison per triple to dispatch on
predicate.

**Fix implemented:**

1. **`axiom_structural_predicate_ids(ids)`** — a function co-located with `extract_axiom` that
   returns the 13 predicate IDs handled by named match arms. This is the single authoritative
   list; drift between the list and the match arms is immediately visible.

2. **`extract_axioms_indexed`** — replaces the `get_all_quads()` loop in `rdf2owl()`. Builds a
   `HashSet` of structural predicates + declared object/data property predicates, then iterates
   only triples with those predicates using the `predicate_index`. Triples with non-axiom
   predicates (rdfs:label, rdfs:comment, annotation properties) are skipped entirely.

3. **ID-based dispatch in `extract_axiom`** — match arms now compare `triple.predicate` and
   `triple.obj` as `GraphElementId` (u32) instead of calling `get_named_resource` + string
   comparison. Also added missing `owl_same_as_id` to `WellKnownIds`.

4. **Equivalence test** — `rdf_owl_translator/src/axiom_parser.rs` (cfg(test)) asserts that the
   indexed and full-scan paths produce the same axiom multiset on diverse test data covering:
   SubClassOf, DisjointWith, EquivalentClass, Domain, Range, ClassAssertion, SameIndividual.

**Status: DONE**

**Design tradeoff surfaced:** Blank-node `rdf:type` objects are still rejected (returning None)
in the ClassAssertion arm, preserving the original behavior. This means `x rdf:type _:restriction1`
does not become a ClassAssertion even when `_:restriction1` is a parsed anonymous restriction.
This is arguably incorrect OWL 2 semantics (the restriction IS a valid class), but fixing it is a
semantics change, not a perf change, and should be a separate labeled commit with its own test.

---

### B8 — O(n²) stratifier bottleneck for pure-positive programs (CRITICAL)

**File:** `datalog/src/stratifier.rs:74`

```rust
// O(n²) — 108k × 108k = 11.7 billion calls for Gene Ontology
for i in 0..rules.len() {
    if let RuleHead::NormalHead(ref head_pattern) = rules[i].head {
        let deps = depending_rules(&rules, head_pattern);  // scans all rules
```

`depending_rules` iterates every rule and calls `quad_patterns_unifiable` on each body atom.
`quad_patterns_unifiable` allocates two `HashMap`s per call. For 108k rules the outer loop runs
108k times, each calling `depending_rules` which runs 108k inner iterations: 11.7 billion
HashMap allocations. The stratifier never completed for the Gene Ontology.

Profiling confirmed: after OWL→Datalog (832 MB RSS, 108k rules, 570 ms), the process hung at
`RulePartitioner::new` indefinitely.

**Root cause:** For a pure-positive program (no `NotPattern` body atoms), stratification is
unnecessary. All rules can be evaluated in one stratum; the semi-naive fixpoint converges
regardless of rule order. The only source of `NotPattern` rules is
`eli/src/eli2rl.rs:241` — the `owl:maxQualifiedCardinality ≤ 1` (at-most-one) rule for
`owl:sameAs`. The Gene Ontology does not trigger this axiom type.

**Fix:** In `RulePartitioner::new`, before building the dependency graph, check whether any
rule has a `NotPattern` body atom. If not (`pure_positive = true`), skip the O(n²) loop
entirely and store only the `rules` vec. In `order_rules`, return `vec![self.rules]` directly.
Total cost for the pure-positive detection scan: O(n × avg_body_len), effectively O(n).

**Status: DONE** (see §Implementation log)

---

### B10 — O(facts × rules) fan-out through all-wildcard rule_map bucket (CRITICAL)

**File:** `datalog/src/datalog.rs` — `wildcard_quad_pattern` used for rule indexing

```rust
// OLD — indexes every rule under (*, *, *, *):
for wc in wildcard_quad_pattern(pattern) {   // up to 16 keys per body atom
    rule_map.entry(wc).or_default().push(PartialRule { ... });
}
```

`wildcard_quad_pattern(pattern)` generates all sub-wildcard combinations of the pattern.
For a rule body atom `(?x, rdfs:subClassOf, ?y, DEFAULT_GRAPH)` (subject + object are
variables), this includes `(*, *, *, *)` — the fully wildcarded key. Because EVERY rule
body atom has at least one variable, every rule was indexed under `(*, *, *, *)`.

Fact lookup also generates `(*, *, *, *)` as one of its 16 keys. The result: every one of
the 1.4 M GO input quads triggered a scan of all 108 k rules via the `(*, *, *, *)` bucket
= 151 billion rule-match attempts, all failing. Even with the B9 fix, materialisation
iteration 0 never completed (killed after 60+ seconds).

**Root cause:** Sub-wildcard expansion is needed for FACT LOOKUP (so a concrete fact can find
rules that have variables in some positions) but NOT for RULE INDEXING (where only the exact
pattern of the body atom is needed — a fact that matches at all will find the rule via the
most-specific key, not via `(*, *, *, *)`).

**Fix:** Replace `wildcard_quad_pattern` with `direct_wildcard_pattern` for rule indexing.
`direct_wildcard_pattern(atom)` maps variables → `Wildcard` and constants → `Resource` to
produce exactly ONE key per body atom — the most specific key reachable from any matching
fact. The fact-side lookup continues generating 16 keys, ensuring every matching rule is
found.

Effect: the rule_map has ~1 entry per body atom instead of ~2–8. The all-wildcard bucket
`(*, *, *, *)` is never populated. Per-fact lookup cost drops from O(all_rules) to
O(matching_rules), which is typically 0–5 for a concrete predicate.

**Status: DONE** (see §Implementation log)

---

### B9 — O(n²) rule_map construction via binary `reduce` (HIGH)

**File:** `datalog/src/reasoner.rs:31`

```rust
let rule_map = rules
    .iter()
    .map(get_partial_matches)         // per-rule map
    .reduce(|a, b| merge_partial_match_maps(vec![a, b]))  // binary fold!
    .unwrap_or_default();
```

`reduce` is a left fold: at step k, it merges the k-entry accumulated map with the new
rule's ~32-entry map by allocating a brand-new HashMap and copying all k+32 entries into it.
Work per step = O(k); total work = Σ(k=1..n) O(k) = O(n²). For 108k rules:
~187 billion HashMap entry moves. The memory profile showed this phase was still running after
60 s even after the stratifier fix.

**Fix:** Replace the reduce with a single in-place fold — iterate all rules once, inserting
each rule's wildcard patterns directly into one pre-allocated HashMap. O(n × wildcards_per_rule)
total, no per-merge allocation.

**Status: DONE** (see §Implementation log)

---

### B6 — Nested HashMap memory overhead in subject/object-predicate indexes (MEDIUM)

**File:** `dag_rdf/src/quadtable.rs:19–22`

```rust
pub subject_predicate_index: HashMap<GraphElementId, HashMap<GraphElementId, Vec<QuadListIndex>>>,
pub object_predicate_index:  HashMap<GraphElementId, HashMap<GraphElementId, Vec<QuadListIndex>>>,
```

Every unique subject (or object) gets its own inner `HashMap`. With ~300 k unique subjects in
Gene Ontology, this is ~300 k inner HashMap structs at ~56 bytes base each ≈ 17 MB of metadata
before any entries are stored. Flattening to `HashMap<(S, P), Vec<index>>` eliminates this
overhead and improves cache locality for SP lookups, at the cost of making subject-only
lookups O(total SP pairs) instead of O(predicates per subject). A mitigating approach:
keep a separate flat `subject_index: HashMap<S, Vec<index>>` for subject-only queries.

**Fix:** Flatten SP/OP indexes to tuple keys; add lightweight subject/object-only indexes.

**Status: PLANNED** (see §Planned work)

---

### B7 — Parallel ingestion and reasoning (Oxford Semantics approach) (HIGH, complex)

The entire pipeline is single-threaded. Oxford Semantics' RDFox uses a lock-free concurrent
hash trie for the triple store, allowing parallel ingestion and parallel rule evaluation. In
Rust, the closest analogues are `dashmap::DashSet` / `dashmap::DashMap` plus `rayon` for
data-parallel iteration.

The key bottleneck for parallelism is that `add_quad` takes `&mut self`, requiring exclusive
access. Replacing the dedup set and indexes with lock-free concurrent structures would allow
multiple threads to insert quads simultaneously during:

1. **Parallel parsing** — chunk the input file, parse independently, merge into the shared
   store.
2. **Parallel materialisation** — divide the delta across rayon threads, each evaluating rules
   and inserting results into the shared store without serializing on a lock.

**Prerequisite:** B1 (semi-naive) must be implemented first so that the per-iteration delta
is small enough to partition efficiently.

**Status: PLANNED** (see §Planned work)

---

## Implementation log

### 2026-05-31 — B1: Semi-naive forward-chaining materialisation

**Changed:** `datalog/src/reasoner.rs`

Replaced `materialise_naive` with `materialise_seminaive`. The new algorithm:

1. Seeds all ground facts from rules into the store.
2. Computes `delta_start = 0` (all current quads are the initial delta).
3. Each iteration: snapshot `quad_list[delta_start..quad_count]` as `delta`, advance
   `delta_start` to `quad_count`, then evaluate rules only against quads in `delta`. Joins
   against non-triggering atoms use the full indexed store.
4. Terminates when `quad_count` does not increase (empty delta).

The old `materialise_naive` is retained as a private method for regression comparison.

**Expected speedup:** 10–50× on ontologies with deep reasoning chains (≥5 fixpoint iterations).

---

### 2026-05-31 — B2: Removed dead `triple_index` field

**Changed:** `dag_rdf/src/quadtable.rs`

Deleted the `triple_index: HashMap<Triple, QuadListIndex>` field and its `HashMap::new()`
initializer. No read site existed anywhere in the codebase.

---

### 2026-05-31 — B3: `four_keys_index` → `HashSet<Quad>`

**Changed:** `dag_rdf/src/quadtable.rs`

Changed `four_keys_index: HashMap<Quad, QuadListIndex>` to `four_keys_index: HashSet<Quad>`.
Updated `add_quad` (insert) and `contains` (lookup). Saves 4–8 bytes per stored quad.

---

### 2026-05-31 — B4: Rule deduplication after OWL → Datalog translation

**Changed:** `owl2rl2datalog/src/lib.rs`

Added sort-and-dedup of the generated `Vec<Rule>` in `owl2datalog()` before returning. Uses
`Rule`'s derived `Ord` implementation for O(n log n) dedup. Expected 20–40% rule-count
reduction for ontologies with many subclass chains.

---

### 2026-05-31 — B5: Predicate-indexed axiom extraction + ID-based dispatch

**Changed:** `rdf_owl_translator/src/axiom_parser.rs`, `rdf_owl_translator/src/translator.rs`,
`rdf_owl_translator/src/ingress.rs`

Three coordinated changes:

1. **`axiom_structural_predicate_ids(ids)`** added to `axiom_parser.rs` — the single
   authoritative list of the 13 predicate IDs handled by named arms of `extract_axiom`.

2. **`extract_axioms_indexed`** in `translator.rs` replaces the `get_all_quads()` full scan.
   Collects structural predicates + declared object/data property predicates into a `HashSet`,
   then iterates only triples with those predicates using the `predicate_index`. Skips rdfs:label,
   rdfs:comment, annotation-property triples, and any other non-axiom predicate.

3. **ID-based dispatch in `extract_axiom`** — predicate and rdf:type-object matching now compares
   `GraphElementId` (u32) instead of calling `get_named_resource` + O(n) string comparison.
   Added missing `owl_same_as_id` to `WellKnownIds`.

Added an in-crate equivalence test that asserts the indexed path and the full-scan produce
identical axiom multisets.

**IMF timing:** RDF→OWL 2 ms → 1 ms. The gain at Gene Ontology scale is larger (skips ~700 k
label/comment/annotation triples entirely).

---

### 2026-06-01 — B10: Direct wildcard indexing eliminates O(facts × rules) fan-out

**Changed:** `datalog/src/datalog.rs`, `datalog/src/reasoner.rs`

Added `direct_wildcard_pattern(quad: &QuadPattern) -> QuadWildcard` alongside the existing
`wildcard_quad_pattern`. The new function maps variables → `Wildcard` and constants → `Resource`
(one key per body atom, no sub-wildcards). Both `DatalogProgram::new`, `add_rule`, and the public
`get_partial_matches` function now use `direct_wildcard_pattern` for rule indexing; fact-side lookup
(`get_rules_for_fact`) continues using `wildcard_quad_pattern` to generate all 16 sub-wildcard keys.

Also added `materialise_one_iteration` and `materialise_seed_facts` as public methods on
`DatalogProgram` to support the new `gene_ontology_materialise_progress` diagnostic test.

**Measured improvement (Gene Ontology, 108k rules, 1.4M input quads, release build):**

Full pipeline end-to-end (previously hung indefinitely):
```
Turtle parse                    2521 ms
RDF → OWL translation            839 ms
OWL → Datalog rules              306 ms
Datalog materialisation         7214 ms   (1 iteration, 0 inferences — correct: GO has no individuals)
SPARQL subClassOf (LIMIT 1000)    82 ms
TOTAL                          11053 ms
```

The 0 inferences is correct: GO is a pure TBox (class hierarchy), and the generated Datalog
rules are ABox rules of the form `(?x, type, Parent) :- (?x, type, Child)`. With no named
individuals, no rules fire. SPARQL queries return results from the raw parsed triples.

---

### 2026-11-14 — B11: Shape-restricted fact-side wildcard probing (#777)

**Changed:** `datalog/src/datalog.rs`, `datalog/src/reasoner.rs`

B10 made fact-side rule lookup O(1) per quad instead of O(rules) per quad — but that O(1) cost
was still "generate all 16 `QuadWildcard` combinations of the ground fact, then do 16 HashMap
probes", paid for *every* delta quad regardless of how many of those 16 shapes any rule body
atom actually uses. For a pure-TBox ontology like the Gene Ontology (every rule has the shape
`(?x, type, Parent) :- (?x, type, Child)` — one fixed shape: subject variable, predicate+object
constant), 15 of the 16 probes per quad could never find anything, since `rule_map` only ever
contains keys of that one shape.

`DatalogProgram` now tracks `rule_map_shapes`/`neg_rule_map_shapes`: a `u16` bitmask (one bit
per of the 16 possible `QuadWildcard` shapes, see `datalog::wildcard_shape_bit`) recording which
shapes are actually present among `rule_map`/`neg_rule_map`'s keys, updated incrementally by both
`DatalogProgram::new` and `add_rule`. `get_rules_for_fact`/`negatively_triggered_rules` now call
the new `wildcard_quad_pattern_for_shapes(pattern, mask)` instead of the unconditional
`wildcard_quad_pattern`, which only builds and probes the shapes actually present — for GO's
single-shape rule set this is 1 probe per delta quad instead of 16. Skipping an absent shape is
sound: if no rule body atom has that shape, `rule_map` cannot contain a key of that shape, so
probing it can never find a match (see the doc comments on `quad_wildcard_shape`/
`wildcard_shape_bit` for the exact bit layout).

The old `wildcard_quad_pattern` (and `get_partial_matches`/`merge_partial_match_maps` from B9)
remain as public API for external callers, just no longer used on the internal fact-side lookup
hot path.

**Correctness tests added** (`datalog/src/reasoner.rs`): a mixed-shape rule set (one GO-shaped
narrow rule plus one rule with a variable predicate) proves the mask is a union across shapes,
not a single guessed shape, and that both rules still fire; `add_rule` after construction with a
not-yet-seen shape updates the mask and the new rule still fires. See
[#777](https://github.com/daghovland/rdf-datalog/issues/777).

**Status: DONE.** A direct wall-clock re-measurement of the Gene Ontology pipeline (`cargo test
--release --ignored gene_ontology_full_pipeline`) was not re-run as part of this PR (the
existing B10 number above, 7214 ms, predates this change); the fix targets exactly the per-quad
constant factor that number was dominated by, but re-baselining the full pipeline end-to-end was
judged out of scope for this PR — see the follow-up filed alongside it.

---

### 2026-05-31 — B9: O(n) rule_map construction replacing O(n²) reduce

**Changed:** `datalog/src/reasoner.rs`

Replaced the `rules.iter().map(get_partial_matches).reduce(|a,b| merge(...))` pattern in
`DatalogProgram::new` with a single in-place fold. All 108k rules' wildcard patterns are now
inserted directly into one pre-allocated HashMap without any intermediate maps or reallocation.
Applied the same fix to `add_rule` (previously also called `merge_partial_match_maps`).

`get_partial_matches` and `merge_partial_match_maps` are retained as public API but no longer
called internally.

**Measured improvement (Gene Ontology, 108k rules, release build):**
- `DatalogProgram::new`: 587 ms, +340 MB RSS (phase completes; previously hung indefinitely)

---

### 2026-05-31 — B8: Pure-positive fast-path in RulePartitioner

**Changed:** `datalog/src/stratifier.rs`

Added `pure_positive: bool` field to `RulePartitioner`. In `new()`, before building the
dependency graph, the code now checks whether any rule contains a `RuleAtom::NotPattern` body
atom. If none do (pure-positive program), the constructor returns immediately with `rule_index`,
`ordered`, `ready_queue`, and `next_queue` all empty — no O(n²) loop runs at all.

`order_rules()` now has an early return for `pure_positive`: it returns `vec![self.rules]`,
moving the already-deduplicated rule vec out without further allocation.

For the Gene Ontology's 108,476 rules: the O(n) scan completes in under 1 ms and the full
11.7-billion-call dependency graph is never built. Programs that do contain negation (including
the existing `non_stratifiable_negative_cycle_panics` and `stratified_negation_with_positive_recursion`
tests) take the unchanged Kahn's-algorithm path. All 17 datalog + 12 OWL integration tests pass.

**Measured improvement (Gene Ontology, 108k rules, release build):**
- `RulePartitioner::new`: 165 ms, +0 MB RSS (previously hung indefinitely)
- Strata: 1 (correct for pure-positive program)

---

## Planned work

### P1 — Single-pass RDF → OWL translation (B5)

**Completed as B5** (see §Implementation log). The `build_*_declarations()` functions were
found to already use indexed queries and are not a bottleneck. The real win was replacing the
`get_all_quads()` axiom scan with predicate-indexed iteration and switching predicate dispatch
from string comparison to `GraphElementId` (u32) comparison.

### P2 — Flat SP/OP indexes (B6)

Change:
```rust
// Before
subject_predicate_index: HashMap<S, HashMap<P, Vec<idx>>>
// After
subject_predicate_index: HashMap<(S, P), Vec<idx>>
subject_index:           HashMap<S, Vec<idx>>   // new, for subject-only queries
```

The `subject_index` replaces the outer map for `get_quads_with_subject` queries. The flat
`(S, P)` map replaces the two-level map for `get_quads_with_subject_predicate`. Same pattern
for object side.

**Estimate:** 1 day. Expected memory saving: 20–50 MB for Gene Ontology.

### P3 — Parallel materialisation with DashMap (B7)

After P1 and P2, the `QuadTable` can be refactored to use `dashmap::DashSet` for the dedup
set and `dashmap::DashMap` for the predicate and SP/OP indexes. This allows `add_quad` to take
`&self` (shared reference) instead of `&mut self`, enabling concurrent insertion from multiple
rayon threads.

The semi-naive delta can be split across `rayon::par_iter()` with each thread independently
evaluating rules and inserting results. Dedup is handled by the lock-free DashSet.

**Prerequisite:** B1 (done), P1, P2.
**Estimate:** 2–3 days. Expected speedup: 2–6× additional on top of B1.

### P4 — Parallel Turtle parsing

Chunk the input file at newline boundaries, parse each chunk in a rayon thread, merge the
`GraphElementManager` and quad tables at the end. The main challenge is blank-node scoping
(each chunk must get a globally unique prefix for blank-node labels).

**Estimate:** 2–3 days. Expected speedup: 2–3× for the parse phase only.

---

## BF Incremental Datalog: memory and performance analysis

This section documents the cost model for the Backward/Forward incremental maintenance
algorithm ([#83](https://github.com/daghovland/rdf-datalog/issues/83)) so that design
decisions can be made with concrete numbers in mind. The measurement plan (D7) is in
[#111](https://github.com/daghovland/rdf-datalog/issues/111).

### Baseline: current QuadTable memory cost per quad

A raw `Quad` is 4 × `u32` = **16 bytes**. The `QuadTable` stores each quad in six structures:

| Structure | Bytes per quad | Notes |
|---|---|---|
| `quad_list: Vec<Quad>` | 16 | Raw storage in insertion order |
| `four_keys_index: HashSet<Quad>` | ~56 | 16-byte key + HashSet load-factor overhead (≈50-75%) |
| `predicate_index` | ~12 | 4-byte `u32` index + amortized `Vec` and `HashMap` entry overhead |
| `triple_id_index` | ~12 | Same |
| `subject_predicate_index` | ~32 | Nested `HashMap<S, HashMap<P, Vec<idx>>>`: outer + inner entry overhead per (S,P) pair |
| `object_predicate_index` | ~32 | Same |
| **Total** | **~160** | **10× raw data** |

Gene Ontology (1.7 M triples): QuadTable alone ≈ **270 MB**, consistent with the +530 MB RSS
observed during Turtle parse (the remainder is the `GraphElementManager` string intern pool and
OS allocator overhead).

The nested `HashMap<S, HashMap<P, Vec<idx>>>` (B6 in planned work) accounts for roughly 40
bytes of the 64-byte SP/OP overhead. Flattening to `HashMap<(S,P), Vec<idx>>` is the
highest-leverage remaining structural improvement before the BF work.

### D1: `derived_quads: HashSet<Quad>` overhead

D1 adds a `HashSet<Quad>` that tracks which quads were inferred by the reasoner (as opposed to
asserted as base facts). The overhead is:

- **~56 bytes per *derived* quad** (same as `four_keys_index`).
- Zero overhead on base facts (only derived quads are members).
- For a pure-TBox workload like Gene Ontology (0 ABox individuals → 0 inferences):
  **zero additional memory**.
- For an ABox-heavy workload like LUBM with 5× expansion:
  5 M derived quads × 56 bytes ≈ **280 MB additional**.

D1 adds no overhead to the `add_quad` hot path (the `HashSet::insert` call in
`add_derived_quad` is the same cost as the existing `four_keys_index` insert).

### D2: DerivedFrom index overhead

D2 is the most memory-intensive addition. For each derived quad it stores a
`Vec<Derivation>`, where each `Derivation` holds the rule ID and the body quads (witnesses)
that were unified to produce the head:

```rust
struct Derivation {
    rule_id: usize,           // 8 bytes
    body_witnesses: Vec<Quad>, // 24-byte Vec header + 16 bytes × body_arity
}
// HashMap<Quad, Vec<Derivation>>: ~56 bytes outer entry + derivation storage
```

For a rule with 2 body atoms and 1 derivation path per derived fact:

```
56 (HashMap entry) + 24 (Vec<Derivation> header) + 8 (rule_id) + 24 (Vec<Quad>) + 32 (2 × 16)
≈ 144 bytes per derived quad (minimum, 1 derivation path)
```

OWL-RL rules vary from 1 to 4 body atoms. Facts derivable via multiple rules (common in
transitive closures and subclass chains) accumulate multiple `Derivation` entries.

**LUBM estimate** (1 M base ABox facts, 5× OWL-RL expansion, avg 1.5 derivation paths):
- Derived quads: 5 M
- DerivedFrom index: 5 M × 144 bytes × 1.5 paths ≈ **1.1 GB additional**
- Total store: baseline ~800 MB + D1 ~280 MB + D2 ~1.1 GB ≈ **2.2 GB**

This is a significant cost. Mitigations are described below.

### Performance model: when BF wins vs. full re-materialisation

The BF algorithm saves work when the set of possibly-deleted derived facts (PD) is small.
PD depends on what was deleted and how deep the derivation chain is.

| Scenario | BF cost | Full re-mat cost | Winner |
|---|---|---|---|
| Delete 1 ABox assertion, shallow chain (depth 1–2) | O(PD) ≪ O(D) | O(D) | **BF** |
| Delete 1 ABox assertion, deep transitive chain | O(D) | O(D) | Tie |
| Delete a TBox class or property | O(D) — cascades everywhere | O(D) | Tie or full re-mat |
| Delete many facts (batch update) | O(D) | O(D) | **Full re-mat** |
| Insert-only updates | Semi-naive; BF not needed | Semi-naive (already done) | N/A |

**Practical tipping point:** when |PD| > ~15–20% of all derived facts, full re-materialisation
is likely cheaper (the forward phase alone costs as much as a fresh run, but BF also paid for
the backward phase). For OWL-RL TBox updates this threshold is almost always exceeded.

**Recommendation for D4 implementation:** check |PD| after the backward phase; fall back to
full re-materialisation automatically if |PD| / |derived| exceeds a configurable threshold
(suggested default: 25%).

### Mitigations

| Mitigation | Memory saving | Complexity |
|---|---|---|
| **Lazy DerivedFrom index** — only build when incremental mode is explicitly enabled; batch-load + full re-mat path pays zero | Eliminates D2 cost for non-incremental use | Low |
| **Compact witness storage** — store `QuadListIndex` (`u32`) in body_witnesses instead of full `Quad` structs | 16 bytes → 4 bytes per witness; D2 overhead drops ~60% | Low |
| **Single-derivation cap** — store only one derivation path per derived fact (arbitrary choice); accept that PD may be slightly over-approximated | Eliminates the multi-path factor | Low; may miss some valid re-derivations (correct but conservative) |
| **Depth cap** — beyond derivation depth k (e.g., k=10), mark facts as "unconditionally derived" and fall back to full re-mat on deletion | Bounds index depth | Medium |
| **Flat SP/OP indexes (B6)** — reduces baseline QuadTable cost by ~40 bytes/quad before BF adds anything | ~68 MB on LUBM | Medium |

The **lazy DerivedFrom** approach is the most important: for the common case (bulk load of a
static ontology, query-only thereafter), building the DerivedFrom index is pure waste. It
should be opt-in, either via a flag on `DatalogProgram` or by constructing an
`IncrementalReasoner` only when incremental updates are expected.

### D7 measurement plan

See [#111](https://github.com/daghovland/rdf-datalog/issues/111) for the tracking issue.

The benchmark must answer three questions:

1. **Memory overhead**: how much does the DerivedFrom index actually consume at LUBM scale
   (scale 1, 5, 10)?
2. **Update latency**: for a single-fact deletion, how does BF latency compare to full
   re-materialization as a function of ontology size and derivation depth?
3. **Tipping point**: at what |Δ⁻| / |base| ratio does full re-materialisation become cheaper?

**Concrete benchmark plan:**

```
corpus:  LUBM scale 1  (~100k triples, ~5 universities)
         LUBM scale 5  (~500k triples)
         LUBM scale 10 (~1M triples)

metrics (measured separately for each scale):
  a. Memory: RSS before and after materialisation; DerivedFrom index size
  b. Baseline: time for full re-materialisation from scratch
  c. BF single delete: delete 1 random ABox triple, measure BF update time
  d. BF batch delete: delete 1%, 5%, 10%, 20% of ABox triples, measure BF vs. full re-mat
  e. Insert-only: add 1% new ABox triples, measure semi-naive update time

implementation:
  - Add `bench_bf_vs_full_remat` to benches/gene_ontology.rs (or a new benches/lubm.rs)
  - Use criterion's `BenchmarkGroup` with `BenchmarkId` parameterised by scale and |Δ⁻|
  - Measure memory via /proc/self/status VmRSS before and after each phase
```

LUBM data can be generated with the standard LUBM data generator (UBA) or downloaded from
public mirrors. Add the download step to `scripts/download_test_ontologies.sh`.

---

## How to run the performance tests

```bash
# Download large ontology files first
bash scripts/download_test_ontologies.sh

# Run all performance tests (skipped by default). Without --release and
# --test-threads=1, timings are inflated and memory figures are polluted by
# the other tests in the same process.
cargo test --release --test performance -- --ignored --nocapture --test-threads=1

# Run just the IMF suite (no download needed)
cargo test --release --test performance imf -- --nocapture --test-threads=1
```
