# RDF→OWL meta-annotation lookup cost — #823

Issue: [#823](https://github.com/daghovland/rdf-datalog/issues/823) (parent epic
[#172](https://github.com/daghovland/rdf-datalog/issues/172)). Context:
[PERFORMANCE.md](PERFORMANCE.md), "Measured baselines, November 2026". The feature
whose lookup this plan changes is [#711](https://github.com/daghovland/rdf-datalog/issues/711)
(PR #804), see [OWL_META_ANNOTATIONS_695_PLAN.md](OWL_META_ANNOTATIONS_695_PLAN.md).

## Cause

`rdf_owl_translator::class_expression_parser::build_annotations` builds the
`annotations` map for every annotation-property triple in the store. PR #804
added a call to `meta_annotations(subject, property, value)` for each of those
triples. `meta_annotations` reads every `(r owl:annotatedSource subject)` triple
and then checks whether `r` has `rdf:type owl:Annotation` and the matching
`owl:annotatedProperty` and `owl:annotatedTarget`.

The work is therefore (annotation triples on a subject) × (reification nodes whose
`owl:annotatedSource` is that subject), summed over all subjects. Almost all of
those reification nodes are `owl:Axiom` nodes, which can never match. The Gene
Ontology `go.ttl` has 131,783 `owl:Axiom` reifications and no `owl:Annotation`
node, so none of this lookup work can produce a result there.

On `go.ttl` this examines 3,757,783 candidate reifications for 650,409 annotation
triples, with no match, and costs about 300 ms of `rdf2owl`. The A/B measurement and
how the time was attributed are in the
[findings comment on #823](https://github.com/daghovland/rdf-datalog/issues/823#issuecomment-7530902381).

## Fix

The meta-annotation index (originally `MetaAnnotationIndex` in `class_expression_parser.rs`;
since [#831](https://github.com/daghovland/rdf-datalog/issues/831) the shared
`ReificationIndex` in `reification_index.rs`, built by `meta_annotation_index`, which also
backs the `owl:Axiom` axiom-annotation lookup) is built once at the start of
`build_annotations_with_stats`:

- It reads the `(r rdf:type owl:Annotation)` triples once (one object+predicate index
  lookup).
- For each such `r` it reads the `owl:annotatedSource`, `owl:annotatedProperty` and
  `owl:annotatedTarget` objects and records `r` under every `(source, property,
  target)` combination (a malformed node with several of one kind matches each, as the
  old scan did).
- `meta_annotations` looks `(subject, property, value)` up in that map instead of
  scanning `owl:annotatedSource` triples. With no `owl:Annotation` node the map is
  empty and the lookup does no work.

The recursion over nested meta-annotations is unchanged; only the lookup of the
reification node changed.

The index and the counter (`AnnotationBuildStats`, `build_annotations_with_stats`) have
comments at the code saying why they exist and what they cost. Downsides: one map entry
per `owl:Annotation` node is held during translation, there is one extra pass over the
`rdf:type owl:Annotation` triples, and the counter widens the module's internals with a
value that only tests and a `debug` log line read. Both can be removed if they are
measured to cost more than they save. The first test below requires **zero** candidates
without `owl:Annotation` nodes, so a fix that merely narrowed the scan would not pass it.

## What is counted

`AnnotationBuildStats::reification_candidates_examined`, returned by
`build_annotations_with_stats`, counts every reification node that the
meta-annotation lookup looks at, whether to check it against a triple or to build
the index. With the index fix that is one per `owl:Annotation` node while building
the index, plus one per index hit. It must not be possible to pass the tests by
moving the scan outside the counter, so the index construction is counted too.

`build_annotations` logs the total at `debug` level.

## Tests

In `rdf_owl_translator/src/class_expression_parser.rs`:

- `meta_annotation_lookup_examines_no_candidates_without_owl_annotation_nodes` — a
  GO-shaped input (one class, 20 annotation triples each reified by an `owl:Axiom`
  carrying a `hasDbXref`, no `owl:Annotation`). Expects 0 candidates; today 400.
- `meta_annotation_lookup_work_is_linear_in_owl_annotation_nodes` — one `owl:Axiom`
  with 20 annotations, each meta-annotated through its own `owl:Annotation`.
  Expects at most `2 * n` = 40 candidates (20 while building the index plus 20
  hits, per the counting rule above); today 400.

Semantics guards (not ignored, pass today):

- Both tests above first assert the recovered annotations (counts and meta-annotations).
- `rdf_owl_translator/tests/translation_tests.rs::translate_nested_meta_annotations_two_levels`
  with `tests/data/nestedMetaAnnotations.ttl`: a two-level nested meta-annotation
  on a `SubClassOf` axiom is recovered at full depth, and a second `owl:Axiom` on
  the same subject gets no meta-annotation.
- The existing round trip `tests/owl_to_rdf_integration.rs::meta_annotation_round_trips_through_rdf`.

## Cost measurement

`meta_annotation_index_cost` (ignored, a measurement that prints numbers) builds the
index over 100k and 1M `owl:Annotation` nodes and reports entries, build time, resident
memory growth, and the time of lookups with and without the counter. Release build,
ThinkPad, on battery (see the note in [PERFORMANCE.md](PERFORMANCE.md)), one run:

| `owl:Annotation` nodes | Entries | Build | RSS growth | Table (`size_of` × capacity) |
|---|---|---|---|---|
| 100,000 | 100,000 | 49 ms | 10.5 MB | 4.6 MB + 100,000 one-element `Vec`s |
| 1,000,000 | 1,000,000 | 733 ms | 126 MB | 73 MB + 1,000,000 one-element `Vec`s |

That is roughly 125 bytes per entry in RSS (table, one heap allocation per `Vec`, and
memory freed by rehashing but still resident). Gene Ontology has no `owl:Annotation`
node, so there the index is empty. The counter was not measurable: 1,000,000 lookups
took 62 ms without it and 72 ms with it (100,000: 3.0 ms and 1.7 ms), the second pass
over the same keys being the noisier effect. Whole-pipeline numbers are in
[PERFORMANCE.md](PERFORMANCE.md).

## Out of scope

- `axiom_parser::get_axiom_annotations` and `get_initial_declarations`' `ann_decls`
  look up `owl:Axiom` reifications the same way. That code predates #804 and has not
  been measured:
  [#831](https://github.com/daghovland/rdf-datalog/issues/831).
- The OWL→Datalog rule-generation slowdown noted in #823 (312 ms → 426 ms between
  `c975d2d` and `4076b2a`) is in a different crate:
  [#830](https://github.com/daghovland/rdf-datalog/issues/830).
