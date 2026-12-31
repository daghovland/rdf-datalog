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
use std::path::Path;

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
#[ignore = "red phase, #932: startup files are not saved"]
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
#[ignore = "red phase, #932: a startup file loaded again gets its old nodes"]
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
#[ignore = "red phase, #932: the changelog is replayed on top of startup files"]
async fn loading_a_file_again_at_startup_brings_back_what_was_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let server = start(dir.path(), FILE).await;
    update(&server, "DELETE DATA { :a :name \"a\" }").await;
    assert_eq!(count(&server, ":a :name \"a\"").await, 0);
    server.shutdown().await;

    let server = start(dir.path(), FILE).await;
    assert_eq!(count(&server, ":a :name \"a\"").await, 1);
}
