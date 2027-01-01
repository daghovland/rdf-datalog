/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! With persistence, facts loaded on the command line are saved like any other
//! facts, and loading a file again has the same effect however and whenever it
//! is done (decision 50).

mod common;

use common::TestServer;
use dag_rdf::Datastore;
use sparql_endpoint::{Config, serve_on_listener};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

/// A named thing, and a blank node.
const FILE: &str = r#"
    @prefix : <http://ex.org/> .
    :a :name "a" .
    _:x :name "x" ; :age 1 .
"#;

/// Starts a server that saves to `dir`, with `file` given on the command line.
async fn start(dir: &Path, file: &str) -> TestServer {
    TestServer::start_writable_persistent(file, dir).await
}

async fn upload(server: &TestServer, file: &str) {
    let request = server.client.post(server.gsp_default_url());
    let request = request.header("content-type", "text/turtle");
    let resp = request.body(file.to_owned()).send().await.unwrap();
    assert!(resp.status().is_success(), "{}", resp.status());
}

async fn update(server: &TestServer, update: &str) {
    let request = server.client.post(server.sparql_url());
    let request = request.header("content-type", "application/sparql-update");
    let body = format!("PREFIX : <http://ex.org/> {update}");
    let resp = request.body(body).send().await.unwrap();
    assert!(resp.status().is_success(), "{update}: {}", resp.status());
}

/// The number of solutions of `pattern`.
async fn count(server: &TestServer, pattern: &str) -> usize {
    let query = format!("PREFIX : <http://ex.org/> SELECT * {{ {pattern} }}");
    let request = server.client.get(server.sparql_query_url(&query));
    let resp = request.send().await.unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    body["results"]["bindings"].as_array().unwrap().len()
}

#[tokio::test]
async fn startup_file_only_has_to_be_loaded_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), FILE).await;
    update(
        &server,
        "DELETE { ?n :age 1 } INSERT { ?n :age 2 } WHERE { ?n :name \"x\" }",
    )
    .await;
    server.shutdown().await;

    let server = start(dir.path(), "").await;
    assert_eq!(count(&server, ":a :name \"a\"").await, 1);
    assert_eq!(count(&server, "?n :name \"x\" ; :age 2").await, 1);
    assert_eq!(count(&server, "?n :age 1").await, 0);
}

/// Every load is a new document with nodes of its own.
#[tokio::test]
async fn loading_a_file_twice_has_the_same_effect_however_it_is_done() {
    // Whether each load is on the command line or an upload, and whether there
    // is a restart between them.
    for (first_at_startup, second_at_startup, restart) in [
        (false, false, false),
        (false, false, true),
        (true, false, false),
        (true, false, true),
        (false, true, true),
        (true, true, true),
    ] {
        let case = format!(
            "at startup: {first_at_startup}, {second_at_startup}; restart between: {restart}"
        );
        let dir = tempfile::tempdir().unwrap();
        let mut server = start(dir.path(), if first_at_startup { FILE } else { "" }).await;
        if !first_at_startup {
            upload(&server, FILE).await;
        }
        if restart {
            server.shutdown().await;
            server = start(dir.path(), if second_at_startup { FILE } else { "" }).await;
        }
        if !second_at_startup {
            upload(&server, FILE).await;
        }
        assert_eq!(count(&server, ":a :name ?name").await, 1, "{case}");
        assert_eq!(count(&server, "?n :name \"x\"").await, 2, "{case}");

        // The second load is saved too.
        server.shutdown().await;
        let server = start(dir.path(), "").await;
        assert_eq!(count(&server, "?n :name \"x\"").await, 2, "{case}, saved");
    }
}

/// The file is loaded now, so it wins over a deletion from before the restart.
#[tokio::test]
async fn loading_a_file_again_at_startup_brings_back_what_was_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), FILE).await;
    update(&server, "DELETE DATA { :a :name \"a\" }").await;
    assert_eq!(count(&server, ":a :name \"a\"").await, 0);
    server.shutdown().await;

    let server = start(dir.path(), FILE).await;
    assert_eq!(count(&server, ":a :name \"a\"").await, 1);
}

/// What the command line gives for `file` and `rules`, saving to `dir`.
fn with_rules(dir: &Path, file: &str, rules: &str) -> (Datastore, Config) {
    let mut ds = Datastore::new(1024);
    turtle::parse_turtle(&mut ds, file.as_bytes()).unwrap();
    let config = Config {
        data_dir: Some(dir.to_path_buf()),
        initial_rules: datalog_parser::parse(rules, &mut ds).unwrap(),
        ..Default::default()
    };
    (ds, config)
}

const RULES: &str = "prefix : <http://ex.org/>
:B [?x] :- :A [?x] .
false :- :B [?x], :NotB [?x] .
";

#[tokio::test]
async fn startup_rules_apply_to_saved_facts() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), "").await;
    upload(&server, "@prefix : <http://ex.org/> . :saved a :A .").await;
    server.shutdown().await;

    let file = "@prefix : <http://ex.org/> . :new a :A .";
    let (store, config) = with_rules(dir.path(), file, RULES);
    let server = TestServer::start_with_config(store, config).await;
    assert_eq!(count(&server, "?x a :B").await, 2);
    server.shutdown().await;

    // What the rules derived is not saved.
    let server = start(dir.path(), "").await;
    assert_eq!(count(&server, "?x a :A").await, 2);
    assert_eq!(count(&server, "?x a :B").await, 0);
}

/// Otherwise the server could not start again, even without the file.
#[tokio::test]
async fn startup_facts_that_contradict_the_rules_are_not_saved() {
    let dir = tempfile::tempdir().unwrap();
    let file = "@prefix : <http://ex.org/> . :x a :A , :NotB .";
    let (store, config) = with_rules(dir.path(), file, RULES);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refused = serve_on_listener(Arc::new(RwLock::new(store)), config, listener).await;
    assert!(refused.unwrap_err().to_string().contains("contradictory"));

    let (store, config) = with_rules(dir.path(), "", RULES);
    let server = TestServer::start_with_config(store, config).await;
    assert_eq!(count(&server, "?s ?p ?o").await, 0);
}
