/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Every write path must bump the store generation, with or without a
//! reasoner ([#899](https://github.com/daghovland/rdf-datalog/issues/899)).
//!
//! With a reasoner, writes go through `reasoner_delta::apply_reasoner_delta`,
//! whose reasoner calls change quads at the `QuadTable` level and so skip
//! `Datastore::add_quad`/`remove_quad`'s generation bump. A missed bump lets
//! a transaction begun before the write commit over it, and lets a stale
//! `If-Match` ETag through.
//!
//! Each test does the same thing for one write path: capture the ETag,
//! begin a transaction and buffer an `INSERT DATA`, do the write, then
//! check that the commit is rejected with 409 and that an update carrying
//! the old ETag is rejected with 412. Each path runs with a rule loaded and
//! without one.

mod common;

use reqwest::StatusCode;
use reqwest::multipart::{Form, Part};

const DS: &str = "ds";

/// Derives `ex:linked` in the default graph from `ex:link` in any graph, so
/// every write below changes derived facts too.
const LINK_RULE: &str = r#"
PREFIX ex: <http://ex/>
ex:linked[?x, ?y] :- ex:link[?x, ?y] ?g .
"#;

const LINK_TURTLE: &str = "<http://ex/a> <http://ex/link> <http://ex/b> .\n";
const UNRELATED_TURTLE: &str = "<http://ex/c> <http://ex/other> <http://ex/d> .\n";
const LINK_TRIG: &str = "<http://ex/g> { <http://ex/a> <http://ex/link> <http://ex/b> . }\n";
const NAMED_GRAPH: &str = "http://ex/g";

const OTTR_DOCUMENT: &str = r#"
@prefix ex:   <http://ex/> .
@prefix ottr: <http://ns.ottr.xyz/0.4/> .

ex:Link [ ottr:IRI ?x, ottr:IRI ?y ] :: {
  ottr:Triple (?x, ex:link, ?y)
} .

ex:Link(<http://ex/a>, <http://ex/b>) .
"#;

const RML_MAPPING: &str = r#"
@prefix rml: <http://w3id.org/rml/> .
@prefix ex:  <http://ex/> .

<http://ex/LinkMap>
    a rml:TriplesMap ;
    rml:logicalSource [
        rml:source "links.csv" ;
        rml:referenceFormulation rml:CSV
    ] ;
    rml:subjectMap [ rml:template "http://ex/{from}" ] ;
    rml:predicateObjectMap [
        rml:predicate ex:link ;
        rml:objectMap [ rml:template "http://ex/{to}" ]
    ] .
"#;

const RML_CSV: &str = "from,to\na,b\n";

/// The write under test.
#[derive(Clone, Copy, Debug)]
enum Write {
    GspPostDefault,
    GspPostNamed,
    GspPostNewGraph,
    GspPostDataset,
    GspPutDefault,
    GspPutNamed,
    GspDeleteNamed,
    DirectPut,
    DirectPost,
    DirectDelete,
    Upload,
    Ottr,
    Rml,
}

impl Write {
    fn direct_url(server: &common::TestServer) -> String {
        format!("{}/rdf-graphs/x", server.base_url)
    }

    /// Data the write needs before the ETag is captured: the deletes need a
    /// graph to delete, and a POST to a named graph needs the graph to exist.
    async fn setup(self, server: &common::TestServer) {
        match self {
            Write::GspPostNamed => {
                let url = server.gsp_named_graph_url(NAMED_GRAPH);
                send_turtle_body(server, url, true, UNRELATED_TURTLE).await
            }
            Write::DirectPost => {
                send_turtle_body(server, Self::direct_url(server), true, UNRELATED_TURTLE).await
            }
            Write::GspDeleteNamed => {
                send_turtle(server, server.gsp_named_graph_url(NAMED_GRAPH), true).await
            }
            Write::DirectDelete => send_turtle(server, Self::direct_url(server), true).await,
            _ => {}
        }
    }

    async fn perform(self, server: &common::TestServer) {
        match self {
            Write::GspPostDefault => send_turtle(server, server.gsp_default_url(), false).await,
            Write::GspPostNamed => {
                send_turtle(server, server.gsp_named_graph_url(NAMED_GRAPH), false).await
            }
            Write::GspPostNewGraph => send_turtle(server, server.gsp_url(), false).await,
            Write::GspPostDataset => {
                let resp = server
                    .client
                    .post(server.gsp_url())
                    .header("content-type", "application/trig")
                    .body(LINK_TRIG)
                    .send()
                    .await
                    .expect("GSP POST failed");
                assert_success(resp, self).await;
            }
            Write::GspPutDefault => send_turtle(server, server.gsp_default_url(), true).await,
            Write::GspPutNamed => {
                send_turtle(server, server.gsp_named_graph_url(NAMED_GRAPH), true).await
            }
            Write::GspDeleteNamed => {
                let url = server.gsp_named_graph_url(NAMED_GRAPH);
                let resp = server.client.delete(url).send().await.expect("DELETE");
                assert_success(resp, self).await;
            }
            Write::DirectPut => send_turtle(server, Self::direct_url(server), true).await,
            Write::DirectPost => send_turtle(server, Self::direct_url(server), false).await,
            Write::DirectDelete => {
                let url = Self::direct_url(server);
                let resp = server.client.delete(url).send().await.expect("DELETE");
                assert_success(resp, self).await;
            }
            Write::Upload => {
                let resp = server
                    .client
                    .post(format!("{}/upload", server.base_url))
                    .header("content-type", "text/turtle")
                    .body(LINK_TURTLE)
                    .send()
                    .await
                    .expect("upload failed");
                assert_success(resp, self).await;
            }
            Write::Ottr => {
                let form = Form::new().part("document", Part::text(OTTR_DOCUMENT));
                let resp = server
                    .client
                    .post(server.dataset_ottr_url(DS))
                    .multipart(form)
                    .send()
                    .await
                    .expect("OTTR POST failed");
                assert_success(resp, self).await;
            }
            Write::Rml => {
                let form = Form::new()
                    .part("mapping", Part::text(RML_MAPPING).file_name("mapping.ttl"))
                    .part("links.csv", Part::text(RML_CSV).file_name("links.csv"));
                let resp = server
                    .client
                    .post(server.dataset_rml_url(DS))
                    .multipart(form)
                    .send()
                    .await
                    .expect("RML POST failed");
                assert_success(resp, self).await;
            }
        }
    }
}

async fn assert_success(resp: reqwest::Response, write: Write) {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    assert!(status.is_success(), "{write:?} failed: {status}: {body}");
}

/// PUT (`put == true`) or POST `LINK_TURTLE` to `url`.
async fn send_turtle(server: &common::TestServer, url: String, put: bool) {
    send_turtle_body(server, url, put, LINK_TURTLE).await
}

async fn send_turtle_body(server: &common::TestServer, url: String, put: bool, body: &'static str) {
    let request = if put {
        server.client.put(url)
    } else {
        server.client.post(url)
    };
    let resp = request
        .header("content-type", "text/turtle")
        .body(body)
        .send()
        .await
        .expect("GSP request failed");
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    assert!(status.is_success(), "GSP write failed: {status}: {body}");
}

async fn load_rules(server: &common::TestServer) {
    let resp = server
        .client
        .post(server.dataset_rules_url(DS))
        .header("Content-Type", "text/x-datalog")
        .body(LINK_RULE)
        .send()
        .await
        .expect("rules post failed");
    assert_eq!(resp.status(), 200, "POST /rules failed");
}

async fn current_etag(server: &common::TestServer) -> String {
    let resp = server
        .client
        .get(server.sparql_query_url("ASK { ?s ?p ?o }"))
        .send()
        .await
        .expect("query failed");
    resp.headers()
        .get("etag")
        .expect("response must carry an ETag")
        .to_str()
        .unwrap()
        .to_string()
}

async fn begin_transaction(server: &common::TestServer) -> String {
    let resp = server
        .client
        .post(server.transaction_begin_url())
        .send()
        .await
        .expect("POST /transaction/begin failed");
    let body: serde_json::Value = resp.json().await.unwrap();
    let tx_id = body["txId"].as_str().expect("txId").to_owned();
    let resp = server
        .client
        .post(format!(
            "{}/sparql?txId={}",
            server.base_url,
            urlencoding::encode(&tx_id)
        ))
        .header("content-type", "application/sparql-update")
        .body("INSERT DATA { <http://ex/tx> <http://ex/p> <http://ex/o> . }")
        .send()
        .await
        .expect("buffered update failed");
    assert_eq!(resp.status(), 200, "buffering INSERT DATA failed");
    tx_id
}

async fn commit_status(server: &common::TestServer, tx_id: &str) -> StatusCode {
    server
        .client
        .post(server.transaction_commit_url(tx_id))
        .send()
        .await
        .expect("commit failed")
        .status()
}

async fn update_with_if_match_status(server: &common::TestServer, etag: &str) -> StatusCode {
    server
        .client
        .post(server.sparql_url())
        .header("content-type", "application/sparql-update")
        .header("if-match", etag)
        .body("INSERT DATA { <http://ex/noop> <http://ex/noop> <http://ex/noop> . }")
        .send()
        .await
        .expect("update failed")
        .status()
}

/// A transaction begun before `write` must not commit, and an update with
/// the ETag from before `write` must be rejected.
async fn assert_write_bumps_generation(write: Write, with_rule: bool) {
    let server = common::TestServer::start_writable("").await;
    if with_rule {
        load_rules(&server).await;
    }
    write.setup(&server).await;

    let old_etag = current_etag(&server).await;
    let tx_id = begin_transaction(&server).await;
    write.perform(&server).await;

    if with_rule {
        let resp = server
            .client
            .get(server.sparql_query_url("ASK { <http://ex/a> <http://ex/linked> <http://ex/b> }"))
            .header("accept", "application/sparql-results+json")
            .send()
            .await
            .expect("ASK failed");
        let body: serde_json::Value = resp.json().await.unwrap();
        let derived = body["boolean"].as_bool().unwrap_or(false);
        let deleting = matches!(write, Write::GspDeleteNamed | Write::DirectDelete);
        assert_eq!(
            derived, !deleting,
            "{write:?} must go through the reasoner (derived fact present: {derived})"
        );
    }

    assert_eq!(
        commit_status(&server, &tx_id).await,
        StatusCode::CONFLICT,
        "{write:?} (rule loaded: {with_rule}): a transaction begun before the \
         write must not commit over it"
    );
    assert_eq!(
        update_with_if_match_status(&server, &old_etag).await,
        StatusCode::PRECONDITION_FAILED,
        "{write:?} (rule loaded: {with_rule}): the ETag from before the write \
         must be stale"
    );
}

macro_rules! write_generation_tests {
    ($($with_rule:ident, $without_rule:ident: $write:expr;)*) => {
        $(
            #[tokio::test]
            async fn $with_rule() {
                assert_write_bumps_generation($write, true).await;
            }

            #[tokio::test]
            async fn $without_rule() {
                assert_write_bumps_generation($write, false).await;
            }
        )*
    };
}

write_generation_tests! {
    gsp_post_default_with_rule, gsp_post_default_without_rule: Write::GspPostDefault;
    gsp_post_named_with_rule, gsp_post_named_without_rule: Write::GspPostNamed;
    gsp_post_new_graph_with_rule, gsp_post_new_graph_without_rule: Write::GspPostNewGraph;
    gsp_post_dataset_with_rule, gsp_post_dataset_without_rule: Write::GspPostDataset;
    gsp_put_default_with_rule, gsp_put_default_without_rule: Write::GspPutDefault;
    gsp_put_named_with_rule, gsp_put_named_without_rule: Write::GspPutNamed;
    gsp_delete_named_with_rule, gsp_delete_named_without_rule: Write::GspDeleteNamed;
    direct_put_with_rule, direct_put_without_rule: Write::DirectPut;
    direct_post_with_rule, direct_post_without_rule: Write::DirectPost;
    direct_delete_with_rule, direct_delete_without_rule: Write::DirectDelete;
    upload_with_rule, upload_without_rule: Write::Upload;
    ottr_with_rule, ottr_without_rule: Write::Ottr;
    rml_with_rule, rml_without_rule: Write::Rml;
}

/// Loading a ruleset changes the derived facts queries see, so it is a
/// write too.
#[tokio::test]
async fn loading_rules_bumps_generation() {
    let server = common::TestServer::start_writable("").await;
    send_turtle(&server, server.gsp_default_url(), false).await;
    let old_etag = current_etag(&server).await;
    let tx_id = begin_transaction(&server).await;
    load_rules(&server).await;
    assert_eq!(
        commit_status(&server, &tx_id).await,
        StatusCode::CONFLICT,
        "a transaction begun before a ruleset load must not commit over it"
    );
    assert_eq!(
        update_with_if_match_status(&server, &old_etag).await,
        StatusCode::PRECONDITION_FAILED,
        "the ETag from before a ruleset load must be stale"
    );
}
