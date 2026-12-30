use dag_rdf::{BlankNodeScope, Datastore, GraphElementManager, IriReference, RdfResource};

#[test]
fn a_blank_node_label_means_one_node_within_its_scope() {
    let mut ds = Datastore::new(100);
    let mut two_references = |scope| {
        ds.in_blank_node_scope(scope, |ds| {
            let resources = &mut ds.resources;
            (
                resources.get_or_create_named_anon_resource("x"),
                resources.get_or_create_named_anon_resource("x"),
            )
        })
    };
    let (first, first_again) = two_references(BlankNodeScope::fresh());
    let (other, _) = two_references(BlankNodeScope::fresh());

    assert_eq!(first, first_again);
    assert_ne!(first, other);
}

#[test]
fn the_same_document_gives_the_same_nodes_every_time() {
    let node = |name, content: &str| {
        BlankNodeScope::for_document(name, content.as_bytes())
            .unwrap()
            .node_for_label("x")
    };
    // The value is stored in changelogs, so it must never change.
    assert_eq!(node("a.ttl", "_:x").to_string(), "b4a728d48f02fd046_1");
    assert_ne!(node("a.ttl", "_:x"), node("a.ttl", "_:x "));
    assert_ne!(node("a.ttl", "_:x"), node("b.ttl", "_:x"));
}

#[test]
fn a_copied_store_makes_nodes_of_its_own() {
    let mut original = Datastore::new(100);
    let mut copy = original.clone();
    let node = |ds: &mut Datastore| {
        let id = ds.new_anonymous_blank_node();
        ds.resources.get_graph_element(id).clone()
    };
    assert_ne!(node(&mut original), node(&mut copy));
}

#[test]
fn test_iri_filtering() {
    let mut manager = GraphElementManager::new(100);

    manager.add_node_resource(RdfResource::Iri(IriReference("http://a.com".to_string())));
    manager.create_unnamed_anon_resource();
    manager.add_node_resource(RdfResource::Iri(IriReference("http://b.com".to_string())));

    let iris = manager.get_iri_resource_ids();
    // 2 explicitly added IRIs + 1 for the default graph pre-populated at ID 0
    assert_eq!(
        iris.len(),
        3,
        "Should find 2 user IRI resources plus the default graph IRI"
    );
}
