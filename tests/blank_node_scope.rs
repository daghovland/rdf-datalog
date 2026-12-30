/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Blank nodes and anonymous individuals are scoped to the document they
//! appear in (decision 43): nodes from different documents are never merged,
//! and within one document the RDF and OWL views name the same node.
//!
//! The HTTP side (updates, uploads, restarts) is covered by
//! `sparql_endpoint/tests/blank_node_scope.rs`.

use dag_rdf::Datastore;
use dagalog::{apply_ontologies, load_file};
use sparql_parser::{NetworkPolicy, ParserContext, QueryResult, execute, parse_query};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

const PREFIXES: &str =
    "PREFIX : <http://ex.org/> PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#> ";

/// Writes each `(file name, content)` to a temporary directory.
fn write_files(files: &[(&str, &str)]) -> (tempfile::TempDir, Vec<PathBuf>) {
    let dir = tempfile::tempdir().unwrap();
    let paths = files
        .iter()
        .map(|(name, content)| {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path
        })
        .collect();
    (dir, paths)
}

/// The store after loading `files` as data.
fn load(files: &[(&str, &str)]) -> Datastore {
    let (_dir, paths) = write_files(files);
    let mut ds = Datastore::new(100);
    for path in &paths {
        load_file(&mut ds, path).unwrap();
    }
    ds
}

/// The store after loading `files` as ontologies and reasoning over them.
fn reason(files: &[(&str, &str)]) -> Datastore {
    let (_dir, paths) = write_files(files);
    let mut ds = Datastore::new(100);
    apply_ontologies(&mut ds, &paths).unwrap();
    ds
}

fn query(ds: &Datastore, query: &str) -> QueryResult {
    let text = format!("{PREFIXES} {query}");
    let mut ctx = ParserContext {
        prefixes: HashMap::new(),
        base: None,
    };
    let (_, parsed) = parse_query(&text, &mut ctx).unwrap();
    execute(&parsed, ds, NetworkPolicy::Deny).unwrap()
}

fn ask(ds: &Datastore, pattern: &str) -> bool {
    match query(ds, &format!("ASK {{ {pattern} }}")) {
        QueryResult::Ask(answer) => answer,
        _ => panic!("ASK did not return a boolean"),
    }
}

const OMN_HEADER: &str = "Prefix: : <http://ex.org/>
Ontology: <http://ex.org/o>
Class: :C
Class: :E
ObjectProperty: :p
";

const RDF_C: &str = "_:x <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex.org/C> .\n";
const RDF_E: &str = "_:x <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex.org/E> .\n";

/// A Manchester Syntax file saying that each anonymous individual has a class.
fn omn(types: &[(&str, &str)]) -> String {
    let frames: String = types
        .iter()
        .map(|(label, class)| format!("Individual: _:{label}\n Types: :{class}\n"))
        .collect();
    format!("{OMN_HEADER}{frames}")
}

/// The same in Functional-Style Syntax.
fn ofn(types: &[(&str, &str)]) -> String {
    let axioms: String = types
        .iter()
        .map(|(label, class)| format!("ClassAssertion(:{class} _:{label})\n"))
        .collect();
    format!("Prefix(:=<http://ex.org/>)\nOntology(<http://ex.org/o>\n{axioms})")
}

/// The same in OWL/XML.
fn owx(types: &[(&str, &str)]) -> String {
    let axioms: String = types
        .iter()
        .map(|(label, class)| {
            format!(
                "<ClassAssertion><Class IRI=\"http://ex.org/{class}\"/>\
                 <AnonymousIndividual nodeID=\"_:{label}\"/></ClassAssertion>"
            )
        })
        .collect();
    format!(
        "<Ontology xmlns=\"http://www.w3.org/2002/07/owl#\" ontologyIRI=\"http://ex.org/o\">{axioms}</Ontology>"
    )
}

// ── One document, one node ────────────────────────────────────────────────────

#[test]
fn same_label_within_one_file_is_one_node() {
    for (name, content) in [
        ("one.ttl", RDF_C.to_owned() + RDF_E),
        ("one.omn", omn(&[("x", "C, :E")])),
        ("one.ofn", ofn(&[("x", "C"), ("x", "E")])),
        ("one.owx", owx(&[("x", "C"), ("x", "E")])),
    ] {
        assert!(ask(&load(&[(name, &content)]), "?x a :C, :E"), "{name}");
    }
}

// ── Different documents, different nodes (#932) ───────────────────────────────

#[test]
fn same_label_in_two_rdf_files_is_two_nodes() {
    for ext in ["ttl", "trig", "nt", "nq"] {
        let ds = load(&[(&format!("c.{ext}"), RDF_C), (&format!("e.{ext}"), RDF_E)]);
        assert!(
            ask(&ds, "?x a :C . ?y a :E"),
            "{ext}: both files are loaded"
        );
        assert!(!ask(&ds, "?x a :C, :E"), "{ext}: the two nodes were merged");
    }
}

#[test]
fn anonymous_individuals_in_two_owl_files_are_two_nodes() {
    for (syntax, c, e) in [
        ("omn", omn(&[("x", "C")]), omn(&[("y", "E")])),
        ("ofn", ofn(&[("x", "C")]), ofn(&[("y", "E")])),
        ("owx", owx(&[("x", "C")]), owx(&[("y", "E")])),
    ] {
        let ds = load(&[(&format!("c.{syntax}"), &c), (&format!("e.{syntax}"), &e)]);
        assert!(
            ask(&ds, "?x a :C . ?y a :E"),
            "{syntax}: both files are loaded"
        );
        assert!(
            !ask(&ds, "?x a :C, :E"),
            "{syntax}: the two nodes were merged"
        );
    }
}

// ── Facts and rules from one document agree on the node (#931) ────────────────

/// `:D` is the class of things with `:p _:x`, so `:d a :D` gives `:d :p _:x`
/// for the very node that `:a :p _:x` mentions.
const HAS_VALUE_OMN: &str = "Class: :D
 EquivalentTo: :p value _:x
Individual: :a
 Facts: :p _:x
Individual: :d
 Types: :D
";

#[test]
fn rules_from_an_owl_file_use_the_same_node_as_its_facts() {
    let ds = reason(&[("o.omn", &format!("{OMN_HEADER}{HAS_VALUE_OMN}"))]);
    assert!(ask(&ds, ":d :p ?x"), "the rule fires");
    assert!(
        ask(&ds, ":a :p ?x . :d :p ?x"),
        "the rule uses another node"
    );
}

#[test]
fn rules_from_an_rdf_file_use_the_same_node_as_its_facts() {
    let ds = reason(&[(
        "o.ttl",
        "@prefix : <http://ex.org/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
         <http://ex.org/o> a owl:Ontology . :p a owl:ObjectProperty . :D a owl:Class .
         :D owl:equivalentClass [ a owl:Restriction ; owl:onProperty :p ; owl:hasValue _:x ] .
         :a :p _:x . :d a :D .",
    )]);
    assert!(ask(&ds, ":d :p ?x"), "the rule fires");
    assert!(
        ask(&ds, ":a :p ?x . :d :p ?x"),
        "the rule uses another node"
    );
}

/// OWL parsers number anonymous individuals from 0, which must not be
/// mistaken for an RDF blank node that happens to be labelled `0`.
#[test]
fn rules_do_not_pick_up_a_node_from_an_unrelated_file() {
    let ds = reason(&[
        ("other.ttl", "@prefix : <http://ex.org/> . :b :p _:0 ."),
        ("o.omn", &format!("{OMN_HEADER}{HAS_VALUE_OMN}")),
    ]);
    assert!(
        !ask(&ds, ":b :p ?x . :d :p ?x"),
        "the rule uses _:0 from other.ttl"
    );
}

/// Annotations on an anonymous individual describe that individual, in the
/// full OWL to RDF translation too.
#[test]
fn annotation_on_an_anonymous_individual_stays_on_its_node() {
    let ontology = owl_functional_parser::parse(
        "Prefix(:=<http://ex.org/>)
         Prefix(rdfs:=<http://www.w3.org/2000/01/rdf-schema#>)
         Ontology(<http://ex.org/o>
         ClassAssertion(:C _:x)
         AnnotationAssertion(rdfs:label _:x \"x\")
         )",
    )
    .unwrap();
    let mut ds = Datastore::new(100);
    let report = owl2rl2datalog::owl2rdf(&mut ds, &ontology);
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    assert!(
        ask(&ds, "?x a :C . ?y rdfs:label \"x\""),
        "both are translated"
    );
    assert!(
        ask(&ds, "?x a :C ; rdfs:label \"x\""),
        "the annotation is on another node"
    );
}

/// The changelog refers to the nodes of `--data` files, which are read again at
/// every start.
#[test]
fn an_unchanged_file_has_the_same_nodes_at_the_next_start() {
    for (name, content) in [("a.ttl", RDF_C.to_owned()), ("a.omn", omn(&[("x", "C")]))] {
        let (_dir, paths) = write_files(&[(name, &content)]);
        let node = || {
            let mut ds = Datastore::new(100);
            load_file(&mut ds, &paths[0]).unwrap();
            match query(&ds, "SELECT ?x { ?x a :C }") {
                QueryResult::Select(result) => result.rows[0]["x"].clone(),
                _ => panic!("SELECT did not return rows"),
            }
        };
        let first_start = node();
        assert_eq!(first_start, node(), "{name}");

        std::fs::write(&paths[0], content + "\n").unwrap();
        assert_ne!(
            first_start,
            node(),
            "{name}: the file is another document now"
        );
    }
}

// ── Blank nodes made by queries ───────────────────────────────────────────────

/// SPARQL 1.1 §4.1.4: a blank node in a query pattern is a variable, not a
/// reference to a node with that label.
#[test]
fn blank_node_label_in_a_query_pattern_matches_like_a_variable() {
    let ds = load(&[("a.ttl", "@prefix : <http://ex.org/> . :a :p :b .")]);
    assert!(ask(&ds, "_:x :p ?o"));
}

/// Nodes made by a `CONSTRUCT` template are new (SPARQL 1.1 §16.2), so they
/// differ from the stored nodes copied into the same result.
#[test]
fn construct_template_node_differs_from_stored_nodes() {
    let ds = load(&[(
        "a.ttl",
        "@prefix : <http://ex.org/> . _:a a :C . _:b a :C . _:c a :C .",
    )]);
    let construct = "CONSTRUCT { ?x a :C . _:new a :E } WHERE { ?x a :C }";
    let QueryResult::Construct(triples) = query(&ds, construct) else {
        panic!("CONSTRUCT did not return triples");
    };
    let subjects: HashSet<_> = triples.iter().map(|t| format!("{:?}", t.subject)).collect();
    assert_eq!(subjects.len(), 6, "3 stored nodes and 3 new ones");
}
