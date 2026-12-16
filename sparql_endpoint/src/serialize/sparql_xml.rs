/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Serializer for `application/sparql-results+xml`
//!
//! Spec: <https://www.w3.org/TR/rdf-sparql-XMLres/>

use dag_rdf::{Datastore, GraphElement, RdfLiteral, RdfResource};
use sparql_parser::SelectResult;

/// Serialize a `SelectResult` as a SPARQL XML result document.
///
/// `store` is needed to resolve RDF 1.2 triple-term bindings recursively
/// (see `graph_element_to_xml` below).
pub fn to_sparql_xml(result: &SelectResult, store: &Datastore) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <sparql xmlns=\"http://www.w3.org/2005/sparql-results#\">\n  <head>\n",
    );
    for var in &result.variables {
        out.push_str("    <variable name=\"");
        out.push_str(&xml_escape(var));
        out.push_str("\"/>\n");
    }
    out.push_str("  </head>\n  <results>\n");
    for row in &result.rows {
        out.push_str("    <result>\n");
        for var in &result.variables {
            if let Some(el) = row.get(var) {
                out.push_str("      <binding name=\"");
                out.push_str(&xml_escape(var));
                out.push_str("\">");
                out.push_str(&graph_element_to_xml(store, el));
                out.push_str("</binding>\n");
            }
        }
        out.push_str("    </result>\n");
    }
    out.push_str("  </results>\n</sparql>\n");
    out
}

/// Serialize an ASK result as a SPARQL XML result document.
pub fn ask_to_sparql_xml(boolean: bool) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <sparql xmlns=\"http://www.w3.org/2005/sparql-results#\">\n  \
         <head/>\n  <boolean>{}</boolean>\n</sparql>\n",
        boolean
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Encode a single `GraphElement` as a SPARQL XML result term.
///
/// RDF 1.2 triple terms (`GraphElement::TripleTerm`) are encoded per the
/// SPARQL 1.2 Query Results XML Format draft's triple-term binding:
/// `<triple><subject>S</subject><predicate>P</predicate><object>O</object></triple>`,
/// where `S`/`P`/`O` are themselves full term encodings (recursive). Spec:
/// <https://www.w3.org/TR/sparql12-results-xml/> (Working Draft, not yet a
/// Recommendation). Epic: #143.
fn graph_element_to_xml(store: &Datastore, el: &GraphElement) -> String {
    match el {
        GraphElement::NodeOrEdge(RdfResource::Iri(iri)) => {
            format!("<uri>{}</uri>", xml_escape(&iri.0))
        }
        GraphElement::NodeOrEdge(RdfResource::AnonymousBlankNode(id)) => {
            format!("<bnode>b{}</bnode>", id)
        }
        GraphElement::GraphLiteral(lit) => literal_to_xml(lit),
        GraphElement::TripleTerm(k) => {
            let subject = graph_element_to_xml(store, store.resources.get_graph_element(k.subject));
            let predicate =
                graph_element_to_xml(store, store.resources.get_graph_element(k.predicate));
            let object = graph_element_to_xml(store, store.resources.get_graph_element(k.obj));
            format!(
                "<triple><subject>{subject}</subject><predicate>{predicate}</predicate><object>{object}</object></triple>"
            )
        }
    }
}

fn literal_to_xml(lit: &RdfLiteral) -> String {
    match lit {
        RdfLiteral::LiteralString(s) => {
            format!("<literal>{}</literal>", xml_escape(s))
        }
        // SPARQL Query Results XML Format has no standard attribute for RDF
        // 1.2 base direction yet; dropped here. Follow-up to #806.
        RdfLiteral::LangLiteral { lang, literal, .. } => {
            format!(
                "<literal xml:lang=\"{}\">{}</literal>",
                xml_escape(lang),
                xml_escape(literal)
            )
        }
        RdfLiteral::TypedLiteral { type_iri, literal } => {
            format!(
                "<literal datatype=\"{}\">{}</literal>",
                xml_escape(&type_iri.0),
                xml_escape(literal)
            )
        }
        RdfLiteral::BooleanLiteral(b) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#boolean\">{}</literal>",
            b
        ),
        RdfLiteral::IntegerLiteral(i) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#integer\">{}</literal>",
            i
        ),
        RdfLiteral::DecimalLiteral(d) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#decimal\">{}</literal>",
            d
        ),
        RdfLiteral::FloatLiteral(f) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#float\">{}</literal>",
            f
        ),
        RdfLiteral::DoubleLiteral(d) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#double\">{}</literal>",
            d
        ),
        RdfLiteral::DateTimeLiteral(dt) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#dateTime\">{}</literal>",
            dt.to_rfc3339()
        ),
        RdfLiteral::DateLiteral(d) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#date\">{}</literal>",
            d
        ),
        RdfLiteral::TimeLiteral(t) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#time\">{}</literal>",
            t
        ),
        RdfLiteral::DurationLiteral(dur) => format!(
            "<literal datatype=\"http://www.w3.org/2001/XMLSchema#duration\">{}</literal>",
            dur
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Regression test for #769: `literal_to_xml` used to encode
    // `DurationLiteral` with `{:?}` (chrono::Duration's Debug impl) instead
    // of its `Display` impl, which is the valid ISO 8601 / xsd:duration
    // lexical form.
    #[test]
    fn duration_literal_value_is_iso8601() {
        let dur = chrono::Duration::seconds(5);
        let xml = literal_to_xml(&RdfLiteral::DurationLiteral(dur));
        let value = xml
            .trim_start_matches(|c| c != '>')
            .trim_start_matches('>')
            .trim_end_matches("</literal>");
        assert!(
            value.starts_with('P') || value.starts_with("-P"),
            "expected ISO 8601 duration lexical form (starting with P or -P), got {value:?} (full: {xml:?})"
        );
    }
}
