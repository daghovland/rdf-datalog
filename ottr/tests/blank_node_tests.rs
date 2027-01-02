//! Which blank node a label in an OTTR document stands for
//! ([#940](https://github.com/daghovland/rdf-datalog/issues/940)):
//!
//! - in a template body, a fresh node for each instance of the template
//!   ([rOTTR 0.2.3](https://spec.ottr.xyz/rOTTR/0.2.3/), "Expansion");
//! - in an instance, one node for the whole document
//!   ([stOTTR 0.1.6](https://spec.ottr.xyz/stOTTR/0.1.6/), "Terms").
//!
//! wOTTR does not define its scopes, so it follows the same rules.

use dag_rdf::ingress::GraphElementId;
use dag_rdf::{Datastore, GraphElement, IriReference, RdfResource};
use ottr::ast::StottrDocument;
use ottr::expand_documents;
use ottr::parser::parse_stottr;
use ottr::wottr::parse_wottr_str;
use std::collections::HashSet;

const PREFIXES: &str = r#"
@prefix ex: <http://example.com/> .
@prefix ottr: <http://ns.ottr.xyz/0.4/> .
"#;

fn stottr(text: &str) -> StottrDocument {
    parse_stottr(&format!("{PREFIXES}{text}")).unwrap()
}

fn wottr(text: &str) -> StottrDocument {
    parse_wottr_str(&format!("{PREFIXES}{text}")).unwrap()
}

fn expanded(docs: &[StottrDocument]) -> Datastore {
    let mut ds = Datastore::new(100);
    expand_documents(docs, &mut ds).unwrap();
    ds
}

/// The ID of `ex:{local}`.
fn ex(ds: &mut Datastore, local: &str) -> GraphElementId {
    let iri = IriReference(format!("http://example.com/{local}"));
    ds.add_resource(GraphElement::NodeOrEdge(RdfResource::Iri(iri)))
}

/// All `?s` in `?s ex:{predicate} ex:{object}`.
fn subjects(ds: &mut Datastore, predicate: &str, object: &str) -> HashSet<GraphElementId> {
    let (predicate, object) = (ex(ds, predicate), ex(ds, object));
    ds.get_triples_with_object_predicate(object, predicate)
        .map(|t| t.subject)
        .collect()
}

/// All `?o` in `ex:{subject} ex:{predicate} ?o`.
fn objects(ds: &mut Datastore, subject: &str, predicate: &str) -> HashSet<GraphElementId> {
    let (subject, predicate) = (ex(ds, subject), ex(ds, predicate));
    ds.get_triples_with_subject_predicate(subject, predicate)
        .map(|t| t.obj)
        .collect()
}

/// The only element of `nodes`, which must be a blank node.
#[track_caller]
fn only_blank_node(ds: &Datastore, nodes: HashSet<GraphElementId>) -> GraphElementId {
    assert_eq!(nodes.len(), 1, "expected exactly one node");
    let node = nodes.into_iter().next().unwrap();
    assert!(
        matches!(
            ds.resources.get_graph_element(node),
            GraphElement::NodeOrEdge(RdfResource::AnonymousBlankNode(_))
        ),
        "expected a blank node"
    );
    node
}

/// The blank node that is the only `?s` in `?s ex:{predicate} ex:{object}`.
#[track_caller]
fn subject(ds: &mut Datastore, predicate: &str, object: &str) -> GraphElementId {
    let nodes = subjects(ds, predicate, object);
    only_blank_node(ds, nodes)
}

/// The blank node that is the only `?o` in `ex:{subject} ex:{predicate} ?o`.
#[track_caller]
fn object(ds: &mut Datastore, subject: &str, predicate: &str) -> GraphElementId {
    let nodes = objects(ds, subject, predicate);
    only_blank_node(ds, nodes)
}

const PERSON_TEMPLATE: &str = r#"
ex:Person [ ?name ] :: {
  ottr:Triple (_:p, ex:type, ex:Human),
  ottr:Triple (_:p, ex:name, ?name)
} .
"#;

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn label_used_twice_in_a_template_body_is_one_node() {
    let doc = stottr(&format!("{PERSON_TEMPLATE} ex:Person(ex:ann) ."));
    let mut ds = expanded(&[doc]);

    assert_eq!(
        subject(&mut ds, "type", "Human"),
        subject(&mut ds, "name", "ann")
    );
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn each_instance_of_a_template_gets_its_own_body_node() {
    let doc = stottr(&format!(
        "{PERSON_TEMPLATE} ex:Person(ex:ann) . ex:Person(ex:bob) ."
    ));
    let mut ds = expanded(&[doc]);

    let ann = subject(&mut ds, "name", "ann");
    let bob = subject(&mut ds, "name", "bob");
    assert_ne!(ann, bob);
    assert_eq!(
        subjects(&mut ds, "type", "Human"),
        HashSet::from([ann, bob])
    );
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn label_in_two_instances_of_a_document_is_one_node() {
    let doc = stottr("ottr:Triple(ex:a, ex:p, _:x) . ottr:Triple(ex:b, ex:p, _:x) .");
    let mut ds = expanded(&[doc]);

    assert_eq!(object(&mut ds, "a", "p"), object(&mut ds, "b", "p"));
}

/// Decision 43: nodes from different documents are never merged, also when the
/// documents are expanded together.
#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn same_label_in_two_documents_is_two_nodes() {
    let first = stottr("ottr:Triple(ex:a, ex:p, _:x) . ottr:Triple(ex:b, ex:p, _:x) .");
    let second = stottr("ottr:Triple(ex:c, ex:p, _:x) . ottr:Triple(ex:d, ex:p, _:x) .");
    let mut ds = expanded(&[first, second]);

    let in_first = object(&mut ds, "a", "p");
    let in_second = object(&mut ds, "c", "p");
    assert_ne!(in_first, in_second);
    assert_eq!(in_first, object(&mut ds, "b", "p"));
    assert_eq!(in_second, object(&mut ds, "d", "p"));
}

/// Decision 49: reading the same document again gives new nodes.
#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn expanding_a_document_again_gives_new_nodes() {
    let doc = stottr("ottr:Triple(ex:a, ex:p, _:x) . ottr:Triple(ex:b, ex:p, _:x) .");
    let mut ds = expanded(std::slice::from_ref(&doc));
    expand_documents(&[doc], &mut ds).unwrap();

    let nodes = objects(&mut ds, "a", "p");
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes, objects(&mut ds, "b", "p"));
}

/// The caller's `_:p` must not be captured by the `_:p` in the template body.
#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn label_passed_as_argument_differs_from_same_label_in_the_body() {
    let doc = stottr(
        r#"
ex:Link [ ?target ] :: {
  ottr:Triple (_:p, ex:tag, ex:Body),
  ottr:Triple (_:p, ex:to, ?target)
} .
ex:Link(_:p) .
ottr:Triple(_:p, ex:tag, ex:Caller) .
"#,
    );
    let mut ds = expanded(&[doc]);

    let body = subject(&mut ds, "tag", "Body");
    let caller = subject(&mut ds, "tag", "Caller");
    assert_ne!(body, caller);

    let to = ex(&mut ds, "to");
    let links: Vec<_> = ds
        .get_triples_with_predicate(to)
        .map(|t| (t.subject, t.obj))
        .collect();
    assert_eq!(links, vec![(body, caller)]);
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn label_passed_to_an_inner_template_stays_the_same_node() {
    let doc = stottr(
        r#"
ex:Inner [ ?node ] :: { ottr:Triple (?node, ex:tag, ex:Inner) } .
ex:Outer [ ?name ] :: {
  ex:Inner (_:p),
  ottr:Triple (_:p, ex:name, ?name)
} .
ex:Outer(ex:ann) .
"#,
    );
    let mut ds = expanded(&[doc]);

    assert_eq!(
        subject(&mut ds, "tag", "Inner"),
        subject(&mut ds, "name", "ann")
    );
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn label_inside_a_list_argument_is_the_same_node_as_outside() {
    let doc = stottr(
        r#"
ex:Items [ ?items ] :: { cross | ottr:Triple (ex:s, ex:item, ++?items) } .
ex:Items((_:x, ex:other)) .
ottr:Triple(_:x, ex:tag, ex:Outside) .
"#,
    );
    let mut ds = expanded(&[doc]);

    let outside = subject(&mut ds, "tag", "Outside");
    let other = ex(&mut ds, "other");
    assert_eq!(
        objects(&mut ds, "s", "item"),
        HashSet::from([outside, other])
    );
}

/// The label is an argument of the expanded instance, so it is resolved once,
/// not once for each list element.
#[track_caller]
fn assert_label_beside_list_is_one_node(expander: &str) {
    let doc = stottr(&format!(
        r#"
ex:Items [ ?items ] :: {{ {expander} | ottr:Triple (_:p, ex:item, ++?items) }} .
ex:Items((ex:a, ex:b)) .
"#
    ));
    let mut ds = expanded(&[doc]);

    assert_eq!(subject(&mut ds, "item", "a"), subject(&mut ds, "item", "b"));
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn label_beside_a_cross_list_is_one_node() {
    assert_label_beside_list_is_one_node("cross");
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn label_beside_a_zip_min_list_is_one_node() {
    assert_label_beside_list_is_one_node("zipMin");
}

/// Each list element gives its own instance of the called template, so that
/// template's body label is a new node each time.
#[track_caller]
fn assert_called_template_gets_a_node_per_element(expander: &str) {
    let doc = stottr(&format!(
        r#"
ex:Item [ ?item ] :: {{
  ottr:Triple (_:p, ex:type, ex:Entry),
  ottr:Triple (_:p, ex:item, ?item)
}} .
ex:Items [ ?items ] :: {{ {expander} | ex:Item (++?items) }} .
ex:Items((ex:a, ex:b)) .
"#
    ));
    let mut ds = expanded(&[doc]);

    let a = subject(&mut ds, "item", "a");
    let b = subject(&mut ds, "item", "b");
    assert_ne!(a, b);
    assert_eq!(subjects(&mut ds, "type", "Entry"), HashSet::from([a, b]));
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn template_called_by_cross_gets_a_body_node_per_element() {
    assert_called_template_gets_a_node_per_element("cross");
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn template_called_by_zip_min_gets_a_body_node_per_element() {
    assert_called_template_gets_a_node_per_element("zipMin");
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn wottr_template_body_label_is_one_node_per_instance() {
    let doc = wottr(
        r#"
ex:Person a ottr:Template ;
  ottr:parameters ( [ ottr:variable _:name ] ) ;
  ottr:pattern
    [ ottr:of ottr:Triple ; ottr:values ( _:p ex:type ex:Human ) ] ,
    [ ottr:of ottr:Triple ; ottr:values ( _:p ex:name _:name ) ] .
[] ottr:of ex:Person ; ottr:values ( ex:ann ) .
[] ottr:of ex:Person ; ottr:values ( ex:bob ) .
"#,
    );
    let mut ds = expanded(&[doc]);

    let ann = subject(&mut ds, "name", "ann");
    let bob = subject(&mut ds, "name", "bob");
    assert_ne!(ann, bob);
    assert_eq!(
        subjects(&mut ds, "type", "Human"),
        HashSet::from([ann, bob])
    );
}

#[test]
#[ignore = "labels get a new node for every triple; see #940"]
fn wottr_label_in_two_instances_is_one_node() {
    let doc = wottr(
        r#"
[] ottr:of ottr:Triple ; ottr:values ( ex:a ex:p _:x ) .
[] ottr:of ottr:Triple ; ottr:values ( ex:b ex:p _:x ) .
"#,
    );
    let mut ds = expanded(&[doc]);

    assert_eq!(object(&mut ds, "a", "p"), object(&mut ds, "b", "p"));
}
