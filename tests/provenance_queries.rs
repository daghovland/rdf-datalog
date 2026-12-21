/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Test harness for the `provenance/` transcript-summary fixtures and their
//! SPARQL query library ([#327](https://github.com/daghovland/rdf-datalog/issues/327),
//! a sub-issue of the agent-provenance epic
//! [#306](https://github.com/daghovland/rdf-datalog/issues/306), depending
//! on [#326](https://github.com/daghovland/rdf-datalog/issues/326)), and
//! generalized for [#334](https://github.com/daghovland/rdf-datalog/issues/334)
//! so that a new `provenance/summaries/pr-<N>.ttl` file an agent writes
//! under [`docs/plans/TRANSCRIPT_SUMMARY_GUIDELINES.md`](../docs/plans/TRANSCRIPT_SUMMARY_GUIDELINES.md)'s
//! convention is picked up automatically -- no test code change required.
//!
//! `all_summary_files()` globs every `provenance/summaries/*.ttl` file at
//! test time instead of the previous hardcoded single-file constant. Two
//! consequences of that generalization, deliberately handled differently:
//!
//! - **Per-file SHACL conformance** (`every_summary_file_conforms_to_shapes`)
//!   validates EACH file in its own freshly-loaded `Datastore` (vocab +
//!   shapes + that one file only), not one merged graph. Merging first
//!   would let a typo'd `ghpull:NNN` reference in file B be silently
//!   "resolved" by a stub some other file A happens to declare, and would
//!   let two files' independent `ghpull:N` stubs collide/duplicate against
//!   `bl:WorkItemRequiredFieldsShape`'s cardinality checks. Per-file
//!   validation is both stricter (catches a file that isn't
//!   self-contained) and matches the actual authoring workflow (one agent
//!   writes one file per PR, in isolation).
//! - **The SPARQL query tests** load the merged set of all summary files
//!   (matching how a real deployment would query across the whole
//!   `provenance/` corpus, and how `provenance/queries/run.sh` already
//!   behaves by globbing `*.ttl`). Their assertions were relaxed from
//!   `assert_eq!` (exact counts, valid only while exactly one fixture
//!   existed) to `>=` lower bounds plus a content check that the original
//!   PR #300 fixture's specific reasoning is still present -- so adding a
//!   new summary file (like `pr-328.ttl`, added by this same issue as the
//!   second worked example) doesn't turn these tests red.
//!   `reasoning_for_pr.sparql` is the one exception: it's parameterized to
//!   PR #300 specifically, so it still returns exactly one row regardless
//!   of how many other summary files are loaded alongside it.
//!
//! `related_to_file`/`related_to_crate` (#351) are the two exceptions to
//! "just glob `provenance/summaries/*.ttl`": their join needs
//! `bl:touchesFile`/`bl:touchesCrate` facts that live in
//! `backlog/examples/snapshot.ttl`, not under `provenance/`, so their
//! loader (`load_all_summaries_and_snapshot`, below) additionally loads
//! that file (matching `provenance/queries/run.sh`'s own default data,
//! which does the same for the same reason -- see that script and
//! `docs/plans/RELATED_TO_QUERIES_PLAN.md`).

use dag_rdf::{Datastore, GraphElement};
use dagalog::{graph_element_display, load_file, run_sparql_query};
use std::path::{Path, PathBuf};

fn repo_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn load(paths: &[&Path]) -> Datastore {
    let mut ds = Datastore::new(10_000);
    for p in paths {
        load_file(&mut ds, p).unwrap_or_else(|e| {
            panic!("{} should parse as Turtle: {e}", p.display());
        });
    }
    ds
}

fn query_file(name: &str) -> String {
    std::fs::read_to_string(repo_path(&format!("provenance/queries/{name}.sparql")))
        .unwrap_or_else(|e| panic!("provenance/queries/{name}.sparql should be readable: {e}"))
}

/// Every `provenance/summaries/*.ttl` file, discovered by globbing the
/// directory rather than naming files individually -- see this module's
/// doc comment. Sorted for deterministic test output/ordering.
fn all_summary_files() -> Vec<PathBuf> {
    let dir = repo_path("provenance/summaries");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{} should be readable: {e}", dir.display()))
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "ttl"))
        .collect();
    files.sort();
    assert!(
        !files.is_empty(),
        "expected at least one provenance/summaries/*.ttl file"
    );
    files
}

const BL_VOCAB: &str = "backlog/ontology/vocabulary.ttl";
const BL_SHAPES: &str = "backlog/ontology/shapes.ttl";
const AGP_VOCAB: &str = "backlog/ontology/agentprov-vocabulary.ttl";
const AGP_SHAPES: &str = "backlog/ontology/agentprov-shapes.ttl";

fn display(row: &std::collections::HashMap<String, GraphElement>, var: &str) -> String {
    row.get(var)
        .map(graph_element_display)
        .unwrap_or_else(|| "(unbound)".to_string())
}

/// Every `provenance/summaries/*.ttl` file must parse cleanly as Turtle.
/// Never ignored, so a syntax regression in any (including a future
/// agent's new file) is caught by CI immediately.
#[test]
fn all_summary_files_parse() {
    for f in all_summary_files() {
        load(&[&repo_path(BL_VOCAB), &repo_path(AGP_VOCAB), &f]);
    }
}

/// Each `provenance/summaries/*.ttl` file, loaded on its OWN (not merged
/// with any other summary file -- see this module's doc comment), must
/// conform to both `agentprov-shapes.ttl` and the relevant `bl:` shapes in
/// `backlog/ontology/shapes.ttl`. This is the guard #334 asked for: a
/// future agent's malformed or non-self-contained summary fails this test
/// (and CI) rather than silently entering the graph.
#[test]
fn every_summary_file_conforms_to_shapes() {
    let shapes = load(&[&repo_path(BL_SHAPES), &repo_path(AGP_SHAPES)]);
    for f in all_summary_files() {
        let data = load(&[&repo_path(BL_VOCAB), &repo_path(AGP_VOCAB), &f]);
        let report = shacl::validate(&data, &shapes).expect("validation must not error");
        assert!(
            report.conforms,
            "{} must conform to bl:/agp: shapes on its own, got violations: {:#?}",
            f.display(),
            report.results
        );
    }
}

fn load_all_summaries() -> Datastore {
    let mut paths = vec![repo_path(BL_VOCAB), repo_path(AGP_VOCAB)];
    paths.extend(all_summary_files());
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    load(&refs)
}

const BL_SNAPSHOT: &str = "backlog/examples/snapshot.ttl";

/// `related_to_file`/`related_to_crate` (#351) need `bl:touchesFile`/
/// `bl:touchesCrate` facts, which live in the backlog snapshot, not in any
/// `provenance/summaries/*.ttl` file -- the real cross-dataset join being
/// proven is that a summary's `agp:reasoningFor` IRI (from `provenance/`)
/// and the snapshot's own `bl:touchesCrate`/`bl:touchesFile` subject (from
/// `backlog/`) are the SAME `ghpull:<N>` resource. `backlog/examples/snapshot.ttl`
/// already has real `bl:touchesCrate` data for PR #300
/// (`ghpull:300 bl:touchesCrate crate:shacl`, matching `../summaries/pr-300.ttl`'s
/// real worked example), so this loads it alongside the summaries rather
/// than fabricating a standalone fixture.
fn load_all_summaries_and_snapshot() -> Datastore {
    let mut paths = vec![repo_path(BL_VOCAB), repo_path(AGP_VOCAB)];
    paths.extend(all_summary_files());
    let mut refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let snapshot = repo_path(BL_SNAPSHOT);
    refs.push(&snapshot);
    load(&refs)
}

/// `backlog/examples/snapshot.ttl` predates PR #358's `bl:touchesFile`
/// loader change and hasn't been regenerated from a live `gh api` call
/// since (see `docs/plans/RELATED_TO_QUERIES_PLAN.md`), so it has no
/// `bl:touchesFile` facts yet. This adds one small inlined fact grounded in
/// PR #300's REAL diff (`shacl/src/evaluate.rs`, checked via
/// `gh pr view 300 --json files`) on top of the merged snapshot+summaries
/// dataset, so `related_to_file.sparql`'s join can be exercised against
/// real content without hand-editing the generated snapshot file.
fn load_all_summaries_snapshot_and_touched_file() -> Datastore {
    let mut ds = load_all_summaries_and_snapshot();
    turtle::parse_turtle(
        &mut ds,
        r#"
        @prefix bl: <https://dagalog.no/ns/backlog#> .
        @prefix ghpull: <https://github.com/daghovland/rdf-datalog/pull/> .
        ghpull:300 bl:touchesFile "shacl/src/evaluate.rs" .
        "#
        .as_bytes(),
    )
    .expect("inlined bl:touchesFile fact should parse as Turtle");
    ds
}

/// Every query file must at least parse and run without error against the
/// full merged corpus of summary files. Never ignored, so a syntax
/// regression is caught by CI.
#[test]
fn all_queries_run_without_error() {
    let ds = load_all_summaries();
    for name in [
        "reasoning_for_pr",
        "reasoned_about_by_agent",
        "sessions_for_issue",
        "all_decision_points",
    ] {
        run_sparql_query(&ds, &query_file(name))
            .unwrap_or_else(|e| panic!("queries/{name}.sparql must run without error: {e}"));
    }
    // related_to_file/related_to_crate (#351) need the backlog snapshot's
    // bl:touchesFile/bl:touchesCrate facts too -- see
    // load_all_summaries_and_snapshot's own doc comment.
    let ds = load_all_summaries_and_snapshot();
    for name in ["related_to_file", "related_to_crate"] {
        run_sparql_query(&ds, &query_file(name))
            .unwrap_or_else(|e| panic!("queries/{name}.sparql must run without error: {e}"));
    }
}

/// "Why was PR #N merged?" -- `reasoning_for_pr.sparql` (parameterized to
/// PR #300 in the shipped file) must return exactly the real distilled
/// summary text for PR #300, regardless of how many other summary files
/// are also loaded (it's parameterized to that one PR).
#[test]
fn reasoning_for_pr_returns_real_summary_text() {
    let ds = load_all_summaries();
    let result = run_sparql_query(&ds, &query_file("reasoning_for_pr")).unwrap();
    assert_eq!(
        result.rows.len(),
        1,
        "expected exactly one summary for PR #300"
    );
    let text = display(&result.rows[0], "summaryText");
    assert!(
        text.contains("sourceShape") || text.contains("qualified"),
        "expected the real PR #300 reasoning (sourceShape resolution / qualified min-max split), got: {text}"
    );
}

/// "What has agent X reasoned about?" -- `reasoned_about_by_agent.sparql`
/// (parameterized to "Claude Sonnet 5" in the shipped file) must find at
/// least the PR #300 summary; it will find every other summary file also
/// attributed to that agent (e.g. `pr-328.ttl`), so this only asserts a
/// lower bound plus that PR #300's text is among the results.
#[test]
fn reasoned_about_by_agent_finds_pr_300() {
    let ds = load_all_summaries();
    let result = run_sparql_query(&ds, &query_file("reasoned_about_by_agent")).unwrap();
    assert!(
        !result.rows.is_empty(),
        "expected at least one summary attributed to the agent"
    );
    let found_pr_300 = result
        .rows
        .iter()
        .any(|r| display(r, "summaryText").contains("sourceShape"));
    assert!(
        found_pr_300,
        "expected the PR #300 summary among the results attributed to the agent"
    );
}

/// "Which sessions worked on issue #N?" -- `sessions_for_issue.sparql`
/// (parameterized to #264, the issue PR #300 closed) must return the
/// session that used it.
#[test]
fn sessions_for_issue_finds_the_session() {
    let ds = load_all_summaries();
    let result = run_sparql_query(&ds, &query_file("sessions_for_issue")).unwrap();
    assert!(
        !result.rows.is_empty(),
        "expected at least one session that used issue #264"
    );
}

/// "All decision points across the backlog" -- `all_decision_points.sparql`
/// must flatten AT LEAST the two real decision points recorded for PR #300
/// (sourceShape resolution, qualified min/max split); other summary files
/// may or may not add their own decision points on top.
#[test]
fn all_decision_points_finds_pr_300_decisions() {
    let ds = load_all_summaries();
    let result = run_sparql_query(&ds, &query_file("all_decision_points")).unwrap();
    assert!(
        result.rows.len() >= 2,
        "expected at least the two decision points recorded for PR #300, got: {:?}",
        result
            .rows
            .iter()
            .map(|r| display(r, "summaryText"))
            .collect::<Vec<_>>()
    );
}

/// PR #300's real GitHub URL, used to key result rows by `?pr` rather than
/// by matching prose in `?text` -- keying by IRI is exact and doesn't risk
/// a false match (or a false miss) if some future summary's `summaryText`
/// happens to also mention "sourceShape"/"ValidationResult", or if
/// `pr-300.ttl` no longer has `agp:abstractText`.
const PR_300: &str = "https://github.com/daghovland/rdf-datalog/pull/300";

fn find_row_by_pr<'a>(
    rows: &'a [std::collections::HashMap<String, GraphElement>],
    pr: &str,
) -> Option<&'a std::collections::HashMap<String, GraphElement>> {
    rows.iter().find(|r| display(r, "pr") == format!("<{pr}>"))
}

/// "I'm about to touch this crate, has anyone reasoned about it before?"
/// -- `related_to_crate.sparql` (parameterized to `crate:shacl` in the
/// shipped file) must find PR #300's summary via the real
/// `bl:touchesCrate` fact already in `backlog/examples/snapshot.ttl`
/// (`ghpull:300 bl:touchesCrate crate:shacl`) joined against
/// `pr-300.ttl`'s `agp:reasoningFor ghpull:300` -- the real cross-dataset
/// join #351 exists to prove.
#[test]
fn related_to_crate_finds_pr_300() {
    let ds = load_all_summaries_and_snapshot();
    let result = run_sparql_query(&ds, &query_file("related_to_crate")).unwrap();
    assert!(
        !result.rows.is_empty(),
        "expected at least one summary whose PR touched crate:shacl"
    );
    assert!(
        find_row_by_pr(&result.rows, PR_300).is_some(),
        "expected a row for PR #300 among the results for crate:shacl, got PRs: {:?}",
        result
            .rows
            .iter()
            .map(|r| display(r, "pr"))
            .collect::<Vec<_>>()
    );
}

/// Same join as above, one level shallower via `bl:touchesFile` instead of
/// `bl:touchesCrate` -- exercised against the merged dataset PLUS the one
/// inlined `bl:touchesFile` fact (see
/// `load_all_summaries_snapshot_and_touched_file`'s doc comment for why
/// it's inlined rather than read off the generated snapshot as-is).
#[test]
fn related_to_file_finds_pr_300() {
    let ds = load_all_summaries_snapshot_and_touched_file();
    let result = run_sparql_query(&ds, &query_file("related_to_file")).unwrap();
    assert!(
        !result.rows.is_empty(),
        "expected at least one summary whose PR touched shacl/src/evaluate.rs"
    );
    assert!(
        find_row_by_pr(&result.rows, PR_300).is_some(),
        "expected a row for PR #300 among the results for shacl/src/evaluate.rs, got PRs: {:?}",
        result
            .rows
            .iter()
            .map(|r| display(r, "pr"))
            .collect::<Vec<_>>()
    );
}

/// `agp:abstractText` is optional (#358): a summary that has one must
/// project it (not the longer `agp:summaryText`) via the `COALESCE` in
/// `related_to_crate.sparql`/`related_to_file.sparql`. `pr-300.ttl` has
/// both, so the `?text` column here must be the short abstract, not the
/// full summary. Selects the row by `?pr` (PR #300's real IRI) rather than
/// by matching `?text` prose, so this stays a genuine independent check of
/// the COALESCE preference rather than begging the question.
#[test]
fn related_to_crate_prefers_abstract_text_when_present() {
    let ds = load_all_summaries_and_snapshot();
    let result = run_sparql_query(&ds, &query_file("related_to_crate")).unwrap();
    let pr_300_row = find_row_by_pr(&result.rows, PR_300).expect("expected a row for PR #300");
    let text = display(pr_300_row, "text");
    assert!(
        text.len() <= 160,
        "expected the short agp:abstractText (<=160 chars) to be preferred over the longer agp:summaryText, got ({} chars): {text}",
        text.len()
    );
}

/// A deliberately malformed summary -- missing `agp:reasoningFor`, and its
/// `agp:summaryText` a degenerate one-line non-summary well under the
/// `sh:minLength` bound `agentprov-shapes.ttl` enforces (#334) -- must fail
/// SHACL validation. Inlined here rather than placed under
/// `provenance/summaries/` (per this module's own glob-based loader and the
/// CI check exercising the same shapes: a malformed fixture living in that
/// directory would be picked up and fail CI for the wrong reason).
#[test]
fn malformed_summary_fails_shacl_validation() {
    let mut data = load(&[&repo_path(BL_VOCAB), &repo_path(AGP_VOCAB)]);
    turtle::parse_turtle(
        &mut data,
        r#"
        @prefix agp: <https://dagalog.no/ns/agentprov#> .
        @prefix prov: <http://www.w3.org/ns/prov#> .
        @prefix ex: <http://example.com/ns#> .
        ex:agent a prov:SoftwareAgent .
        ex:session a agp:AgentSession ; prov:wasAssociatedWith ex:agent .
        ex:malformed a agp:TranscriptSummary ;
            agp:summaryText "Fixed it." ;
            prov:wasAttributedTo ex:agent ;
            prov:wasGeneratedBy ex:session .
        "#
        .as_bytes(),
    )
    .expect("malformed scratch fixture should parse as Turtle");
    let shapes = load(&[&repo_path(BL_SHAPES), &repo_path(AGP_SHAPES)]);
    let report = shacl::validate(&data, &shapes).expect("validation must not error");
    assert!(
        !report.conforms,
        "a summary missing agp:reasoningFor with a too-short agp:summaryText must fail validation"
    );
}

// ── Decision log (#844) ─────────────────────────────────────────────────────
//
// `backlog/decisions/decision-<N>.ttl` holds one numbered, one-sentence
// `bl:Decision` per file (see docs/plans/DECISION_LOG_844_PLAN.md and
// backlog/ontology/MODELING_NOTES.md "`bl:Decision`: the decision log
// (#844)"). Unlike `provenance/summaries/`, the decision corpus is
// SHACL-validated as ONE merged graph, not per file: `bl:supersedes` points
// from one decision file into another, and `bl:decisionNumber` uniqueness is
// by definition a cross-file property, so neither can be checked one file
// at a time.

const DECISION_IRI_PREFIX: &str = "https://dagalog.no/id/decision/";

/// Every `backlog/decisions/*.ttl` file, discovered by globbing (same
/// reasoning as `all_summary_files`: a new decision file is picked up with
/// no test change).
fn all_decision_files() -> Vec<PathBuf> {
    let dir = repo_path("backlog/decisions");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{} should be readable: {e}", dir.display()))
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "ttl"))
        .collect();
    files.sort();
    assert!(
        !files.is_empty(),
        "expected at least one backlog/decisions/*.ttl file"
    );
    files
}

/// The bl:/agp: vocabularies plus every real decision file, merged.
fn load_all_decisions() -> Datastore {
    let mut paths = vec![repo_path(BL_VOCAB), repo_path(AGP_VOCAB)];
    paths.extend(all_decision_files());
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    load(&refs)
}

/// The real decision corpus plus an inline Turtle fixture on top.
fn load_all_decisions_with(extra_turtle: &str) -> Datastore {
    let mut ds = load_all_decisions();
    turtle::parse_turtle(&mut ds, extra_turtle.as_bytes())
        .expect("inline decision fixture should parse as Turtle");
    ds
}

fn validate_decisions(data: &Datastore) -> shacl::ValidationReport {
    let shapes = load(&[&repo_path(BL_SHAPES), &repo_path(AGP_SHAPES)]);
    shacl::validate(data, &shapes).expect("validation must not error")
}

/// Rewrite the `VALUES ?<var> { ... }` line of a query, the same
/// substitution `provenance/queries/run.sh` performs for its optional second
/// argument -- so a test exercises the shipped query text with a different
/// parameter, without a second copy of the query.
fn with_values(query: &str, replacement: &str) -> String {
    let mut replaced = false;
    let out: Vec<String> = query
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if !replaced && trimmed.starts_with("VALUES ?") && trimmed.contains('{') {
                replaced = true;
                let indent = &line[..line.len() - trimmed.len()];
                let head = &trimmed[..=trimmed.find('{').unwrap()];
                format!("{indent}{head} {replacement} }}")
            } else {
                line.to_string()
            }
        })
        .collect();
    assert!(replaced, "query has no VALUES line to substitute");
    out.join("\n")
}

/// A superseded/superseding pair, numbered far above the real log so it can
/// never collide with a real decision. Inline, never under
/// `backlog/decisions/`: the real log must not contain fake supersessions.
const SUPERSEDED_PAIR_FIXTURE: &str = r#"
@prefix bl: <https://dagalog.no/ns/backlog#> .
@prefix prov: <http://www.w3.org/ns/prov#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix decision: <https://dagalog.no/id/decision/> .
@prefix session: <https://dagalog.no/ns/agentprov/session#> .

<https://orcid.org/0000-0002-3569-8838> a prov:Person ; rdfs:label "Dag Hovland" .

decision:9001 a bl:Decision ;
    bl:decisionNumber 9001 ;
    bl:decisionText "Zebrafish fixtures use the old widget format." ;
    bl:decidedAt "2026-01-01T00:00:00Z"^^xsd:dateTime ;
    prov:wasAttributedTo <https://orcid.org/0000-0002-3569-8838> .

decision:9002 a bl:Decision ;
    bl:decisionNumber 9002 ;
    bl:decisionText "Zebrafish fixtures use the new widget format, replacing decision 9001." ;
    bl:decidedAt "2026-02-01T00:00:00Z"^^xsd:dateTime ;
    prov:wasAttributedTo <https://orcid.org/0000-0002-3569-8838> ;
    bl:supersedes decision:9001 .
"#;

/// Every `backlog/decisions/*.ttl` file must parse cleanly on its own.
#[test]
fn all_decision_files_parse() {
    for f in all_decision_files() {
        load(&[&repo_path(BL_VOCAB), &repo_path(AGP_VOCAB), &f]);
    }
}

/// The merged decision corpus must conform to the bl:/agp: shapes -- the
/// guard that makes a malformed new decision fail CI.
#[test]
fn decision_corpus_conforms_to_shapes() {
    let report = validate_decisions(&load_all_decisions());
    assert!(
        report.conforms,
        "backlog/decisions/*.ttl must conform to bl:/agp: shapes, got violations: {:#?}",
        report.results
    );
}

/// `decision-<N>.ttl` must hold exactly one `bl:Decision`, whose IRI is
/// `https://dagalog.no/id/decision/<N>` and whose `bl:decisionNumber` is
/// `<N>` -- so file name, IRI and number can never drift apart.
#[test]
fn decision_file_name_iri_and_number_agree() {
    let query = r#"
        PREFIX bl: <https://dagalog.no/ns/backlog#>
        SELECT ?d ?n WHERE { ?d a bl:Decision ; bl:decisionNumber ?n . }
    "#;
    for f in all_decision_files() {
        let stem = f.file_stem().unwrap().to_string_lossy().to_string();
        let n: u64 = stem
            .strip_prefix("decision-")
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("{} must be named decision-<N>.ttl", f.display()));
        let ds = load(&[&repo_path(BL_VOCAB), &f]);
        let result = run_sparql_query(&ds, query).unwrap();
        assert_eq!(
            result.rows.len(),
            1,
            "{} must contain exactly one bl:Decision with a bl:decisionNumber",
            f.display()
        );
        let row = &result.rows[0];
        assert_eq!(
            display(row, "d"),
            format!("<{DECISION_IRI_PREFIX}{n}>"),
            "{}: decision IRI must match the file name",
            f.display()
        );
        assert_eq!(
            display(row, "n"),
            format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
            "{}: bl:decisionNumber must be {n}",
            f.display()
        );
    }
}

/// `decision_search` matches case-insensitively: an upper-case keyword finds
/// a seeded decision whose text has it in lower case.
#[test]
fn decision_search_finds_seeded_decision_case_insensitively() {
    let ds = load_all_decisions();
    let query = with_values(&query_file("decision_search"), r#""TIBERIUS""#);
    let result = run_sparql_query(&ds, &query).unwrap();
    assert!(
        result
            .rows
            .iter()
            .any(|r| display(r, "decision") == format!("<{DECISION_IRI_PREFIX}4>")),
        "expected decision 4 (rml stays sync, bridges tiberius) for keyword TIBERIUS, got: {:?}",
        result
            .rows
            .iter()
            .map(|r| display(r, "text"))
            .collect::<Vec<_>>()
    );
}

/// `decision_search` reports which decision superseded a match.
#[test]
fn decision_search_reports_superseding_decision() {
    let ds = load_all_decisions_with(SUPERSEDED_PAIR_FIXTURE);
    let query = with_values(&query_file("decision_search"), r#""zebrafish""#);
    let result = run_sparql_query(&ds, &query).unwrap();
    let old = result
        .rows
        .iter()
        .find(|r| display(r, "decision") == format!("<{DECISION_IRI_PREFIX}9001>"))
        .expect("decision 9001 should match keyword zebrafish");
    assert_eq!(
        display(old, "supersededBy"),
        format!("<{DECISION_IRI_PREFIX}9002>")
    );
    let new = result
        .rows
        .iter()
        .find(|r| display(r, "decision") == format!("<{DECISION_IRI_PREFIX}9002>"))
        .expect("decision 9002 should match keyword zebrafish");
    assert_eq!(display(new, "supersededBy"), "(unbound)");
}

/// `all_active_decisions` leaves out a superseded decision but keeps the one
/// that superseded it, and keeps the real (never-superseded) seed decisions.
#[test]
fn all_active_decisions_excludes_superseded() {
    let ds = load_all_decisions_with(SUPERSEDED_PAIR_FIXTURE);
    let result = run_sparql_query(&ds, &query_file("all_active_decisions")).unwrap();
    let decisions: Vec<String> = result.rows.iter().map(|r| display(r, "decision")).collect();
    assert!(
        !decisions.contains(&format!("<{DECISION_IRI_PREFIX}9001>")),
        "superseded decision 9001 must not be listed as active, got: {decisions:?}"
    );
    assert!(
        decisions.contains(&format!("<{DECISION_IRI_PREFIX}9002>")),
        "superseding decision 9002 must be listed as active, got: {decisions:?}"
    );
    assert!(
        decisions.contains(&format!("<{DECISION_IRI_PREFIX}1>")),
        "real seed decision 1 must be listed as active, got: {decisions:?}"
    );
}

/// The superseded-pair fixture is itself valid, so the malformed cases below
/// fail for their own reason and not because the baseline is broken.
#[test]
fn superseded_pair_fixture_conforms() {
    let report = validate_decisions(&load_all_decisions_with(SUPERSEDED_PAIR_FIXTURE));
    assert!(
        report.conforms,
        "the superseded-pair fixture must conform, got: {:#?}",
        report.results
    );
}

const MALFORMED_PREFIXES: &str = r#"
@prefix bl: <https://dagalog.no/ns/backlog#> .
@prefix prov: <http://www.w3.org/ns/prov#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix decision: <https://dagalog.no/id/decision/> .
@prefix session: <https://dagalog.no/ns/agentprov/session#> .
@prefix ex: <http://example.com/ns#> .
<https://orcid.org/0000-0002-3569-8838> a prov:Person ; rdfs:label "Dag Hovland" .
session:bot a prov:SoftwareAgent ; rdfs:label "Some agent" .
"#;

/// Validate the real corpus plus one malformed decision, and assert it fails
/// with at least one result on `focus` whose message contains `needle`.
fn assert_malformed(decision_turtle: &str, focus: &str, needle: &str) {
    let fixture = format!("{MALFORMED_PREFIXES}\n{decision_turtle}");
    let report = validate_decisions(&load_all_decisions_with(&fixture));
    assert!(
        !report.conforms,
        "malformed decision {focus} must fail validation"
    );
    assert!(
        report
            .results
            .iter()
            .any(|r| r.focus_node.as_deref() == Some(focus)
                && r.message.as_deref().is_some_and(|m| m.contains(needle))),
        "expected a violation on {focus} mentioning {needle:?}, got: {:#?}",
        report.results
    );
}

#[test]
fn decision_missing_text_fails_validation() {
    assert_malformed(
        r#"decision:9101 a bl:Decision ;
            bl:decisionNumber 9101 ;
            bl:decidedAt "2026-01-01T00:00:00Z"^^xsd:dateTime ;
            prov:wasAttributedTo <https://orcid.org/0000-0002-3569-8838> ."#,
        "https://dagalog.no/id/decision/9101",
        "bl:decisionText",
    );
}

#[test]
fn decision_text_too_long_fails_validation() {
    let long_text = "a".repeat(301);
    assert_malformed(
        &format!(
            r#"decision:9102 a bl:Decision ;
            bl:decisionNumber 9102 ;
            bl:decisionText "{long_text}" ;
            bl:decidedAt "2026-01-01T00:00:00Z"^^xsd:dateTime ;
            prov:wasAttributedTo <https://orcid.org/0000-0002-3569-8838> ."#
        ),
        "https://dagalog.no/id/decision/9102",
        "bl:decisionText",
    );
}

/// The rationale is optional but short: background, not a design doc.
#[test]
fn decision_rationale_too_long_fails_validation() {
    let long_rationale = "a".repeat(501);
    assert_malformed(
        &format!(
            r#"decision:9106 a bl:Decision ;
            bl:decisionNumber 9106 ;
            bl:decisionText "A decision with an overly long rationale." ;
            bl:decisionRationale "{long_rationale}" ;
            bl:decidedAt "2026-01-01T00:00:00Z"^^xsd:dateTime ;
            prov:wasAttributedTo <https://orcid.org/0000-0002-3569-8838> ."#
        ),
        "https://dagalog.no/id/decision/9106",
        "bl:decisionRationale",
    );
}

/// A second decision reusing a real decision's number (1) under a different
/// IRI is caught by the `sh:sparql` uniqueness constraint.
#[test]
fn duplicate_decision_number_fails_validation() {
    assert_malformed(
        r#"decision:9103 a bl:Decision ;
            bl:decisionNumber 1 ;
            bl:decisionText "A decision that accidentally reuses number 1." ;
            bl:decidedAt "2026-01-01T00:00:00Z"^^xsd:dateTime ;
            prov:wasAttributedTo <https://orcid.org/0000-0002-3569-8838> ."#,
        "https://dagalog.no/id/decision/9103",
        "unique",
    );
}

#[test]
fn supersedes_non_decision_fails_validation() {
    assert_malformed(
        r#"ex:notADecision a bl:Label ; rdfs:label "not a decision" .
        decision:9104 a bl:Decision ;
            bl:decisionNumber 9104 ;
            bl:decisionText "A decision superseding something that is not a decision." ;
            bl:decidedAt "2026-01-01T00:00:00Z"^^xsd:dateTime ;
            prov:wasAttributedTo <https://orcid.org/0000-0002-3569-8838> ;
            bl:supersedes ex:notADecision ."#,
        "https://dagalog.no/id/decision/9104",
        "must point at another bl:Decision",
    );
}

/// Superseding needs Dag: a decision carrying `bl:supersedes` must be
/// attributed to a `prov:Person`, not a software agent.
#[test]
fn supersession_by_software_agent_fails_validation() {
    assert_malformed(
        r#"decision:9105 a bl:Decision ;
            bl:decisionNumber 9105 ;
            bl:decisionText "An agent superseding decision 1 on its own." ;
            bl:decidedAt "2026-01-01T00:00:00Z"^^xsd:dateTime ;
            prov:wasAttributedTo session:bot ;
            bl:supersedes decision:1 ."#,
        "https://dagalog.no/id/decision/9105",
        "not a software agent",
    );
}

/// Both decision-log queries run without error against the real corpus.
#[test]
fn decision_queries_run_without_error() {
    let ds = load_all_decisions();
    for name in ["decision_search", "all_active_decisions"] {
        run_sparql_query(&ds, &query_file(name))
            .unwrap_or_else(|e| panic!("queries/{name}.sparql must run without error: {e}"));
    }
}
