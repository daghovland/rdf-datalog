/*
Copyright (C) 2026 Dag Hovland
This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.
This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for more details.
You should have received a copy of the GNU General Public License along with this program. If not, see <https://www.gnu.org/licenses/>.
Contact: hovlanddag@gmail.com
*/

//! Minimal SPARQL 1.1 Update parser and executor.
//!
//! Supported operations: INSERT DATA, DELETE DATA, CLEAR, DROP, CREATE.
//! Each operation may appear in a `;`-separated sequence.
//!
//! Spec: <https://www.w3.org/TR/sparql11-update/>

use crate::persistence::{LogEntry, to_repr};
use crate::reasoner_delta::{
    DeltaError, apply_reasoner_delta, extensional_graph_quads, is_deletable,
};
use dag_rdf::ingress::{DEFAULT_GRAPH_ELEMENT_ID, GraphElementId};
use dag_rdf::{Datastore, GraphElement, IriReference, RdfResource, ingress};
use datalog::IncrementalReasoner;
use sparql_parser::ast::{Query, QueryComponent, Term, TriplePattern};
use sparql_parser::{
    NetworkPolicy, ParseFailureInfo, ParserContext, QueryResult, SolutionRow, describe_parse_error,
    execute, parse_query,
};
use std::collections::HashMap;
use std::collections::HashSet;
use std::fmt;

/// Error from [`apply_prepared_update`].
///
/// Distinguishes a client-triggered logical contradiction (mapped to `409
/// Conflict` by the endpoint, mirroring the existing `owl:Nothing`
/// constraint-violation convention) from any other update failure (parse
/// error, rejected `LOAD`, persistence error, etc — mapped to 400/500 as
/// before). See [#301](https://github.com/daghovland/rdf-datalog/issues/301).
#[derive(Debug)]
pub enum UpdateError {
    /// A `RuleHead::Contradiction` rule fired while re-materialising after
    /// this update. The live store has already been rolled back to its
    /// pre-update state (net delta undone, derived closure rebuilt from the
    /// surviving base facts) by the time this is returned.
    Contradiction(String),
    /// Any other update failure. Message is user-facing.
    Other(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Contradiction(m) | UpdateError::Other(m) => write!(f, "{m}"),
        }
    }
}

impl From<String> for UpdateError {
    fn from(s: String) -> Self {
        UpdateError::Other(s)
    }
}

// ── AST ───────────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub enum UpdateOp {
    InsertData {
        content: String,
        /// Prefixes in scope at this point in the request (from `PREFIX`
        /// declarations in the request's own prologue). See
        /// [#392](https://github.com/daghovland/rdf-datalog/issues/392).
        prefixes: HashMap<String, String>,
    },
    DeleteData {
        content: String,
        /// Prefixes in scope at this point in the request; see `InsertData`.
        prefixes: HashMap<String, String>,
    },
    ClearDefault,
    ClearNamed,
    ClearAll,
    ClearGraph(String),
    DropDefault,
    DropNamed,
    DropAll,
    DropGraph(String),
    CreateGraph(String),
    /// `LOAD [SILENT] <url> [INTO GRAPH <graph>]`.
    ///
    /// Parsed for syntax conformance; execution (actual HTTP fetch) is not
    /// implemented.
    LoadGraph {
        source: String,
        into: Option<String>,
        /// Whether `LOAD SILENT` was specified (errors are suppressed when true).
        silent: bool,
    },
    /// `INSERT { template } WHERE { pattern }`.
    ///
    /// Not yet logged for persistence.
    InsertWhere {
        template: String,
        pattern: String,
        /// Prefixes in scope at this point in the request; see `InsertData`.
        prefixes: HashMap<String, String>,
    },
    /// `DELETE { template } WHERE { pattern }`.
    ///
    /// Not yet logged for persistence.
    DeleteWhere {
        template: String,
        pattern: String,
        /// Prefixes in scope at this point in the request; see `InsertData`.
        prefixes: HashMap<String, String>,
    },
    /// `DELETE { delete_template } INSERT { insert_template } WHERE { pattern }`.
    ///
    /// Not yet logged for persistence.
    DeleteInsertWhere {
        delete_template: String,
        insert_template: String,
        pattern: String,
        /// Prefixes in scope at this point in the request; see `InsertData`.
        prefixes: HashMap<String, String>,
    },
}

// ── Parser ────────────────────────────────────────────────────────────────────

fn skip_ws(s: &str) -> &str {
    let mut s = s.trim_start();
    // Also skip `# comment` lines (SPARQL Update comment syntax)
    while let Some(rest) = s.strip_prefix('#') {
        let nl = rest.find('\n').map(|i| i + 1).unwrap_or(rest.len());
        s = rest[nl..].trim_start();
    }
    s
}

/// Parse SPARQL Update prologue declarations (`BASE` and `PREFIX`) that may
/// appear before the first operation or between `;`-separated operations.
///
/// Returns the captured `(prefix_name, iri)` pairs — in declaration order, so
/// a later declaration of the same name in the same call shadows an earlier
/// one when folded into a running map by the caller — alongside the
/// remaining, unconsumed text. `BASE` declarations are recognised (so they
/// don't trip the "expected ';'" catch-all in `parse_update`) but not
/// otherwise acted upon; see [#392](https://github.com/daghovland/rdf-datalog/issues/392),
/// which is scoped to `PREFIX` resolution.
fn skip_prologue(s: &str) -> (Vec<(String, String)>, &str) {
    let mut rest = skip_ws(s);
    let mut prefixes = Vec::new();
    loop {
        if let Some(r) = kw(rest, "PREFIX") {
            // PREFIX prefix: <iri>
            let r = skip_ws(r);
            let colon = match r.find(':') {
                Some(i) => i,
                None => break,
            };
            let name = r[..colon].trim().to_string();
            let after_colon = skip_ws(&r[colon + 1..]);
            if let Some((iri, after_iri)) = take_iri(after_colon) {
                prefixes.push((name, iri));
                rest = skip_ws(after_iri);
            } else {
                break;
            }
        } else if let Some(r) = kw(rest, "BASE") {
            // BASE <iri> — recognised but not otherwise acted upon (out of
            // scope for #392).
            let r = skip_ws(r);
            if let Some(gt) = r.find('>') {
                rest = skip_ws(&r[gt + 1..]);
            } else {
                break;
            }
        } else {
            break;
        }
    }
    (prefixes, rest)
}

/// Parse a graph reference: either `<iri>` or a prefixed name (`prefix:local`).
///
/// Returns `(graph_ref_string, remainder)`.
fn take_iri_or_prefixed(s: &str) -> Option<(String, &str)> {
    let s = skip_ws(s);
    if s.starts_with('<') {
        return take_iri(s);
    }
    // Prefixed name: scan to first whitespace or structural char
    let end = s
        .find(|c: char| c.is_whitespace() || matches!(c, '{' | '}' | ';' | '(' | ')' | ',' | '.'))
        .unwrap_or(s.len());
    if end > 0 && s[..end].contains(':') {
        Some((s[..end].to_string(), &s[end..]))
    } else {
        None
    }
}

/// Returns `true` if `s` contains a SPARQL variable marker (`?` or `$` followed
/// by a letter or `_`) outside of quoted string literals.
///
/// Used to reject variables inside INSERT DATA / DELETE DATA blocks.
fn content_has_variable(s: &str) -> bool {
    let mut in_str = false;
    let mut str_ch = '"';
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if in_str {
            if c == str_ch && (i == 0 || chars[i - 1] != '\\') {
                in_str = false;
            }
        } else {
            match c {
                '#' => {
                    // Skip rest of line
                    while i < n && chars[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                '"' | '\'' => {
                    in_str = true;
                    str_ch = c;
                }
                '?' | '$' if i + 1 < n && (chars[i + 1].is_alphabetic() || chars[i + 1] == '_') => {
                    return true;
                }
                _ => {}
            }
        }
        i += 1;
    }
    false
}

/// Returns `true` if `s` contains a blank node label (`_:name`) outside of
/// quoted string literals.
///
/// Used to detect blank nodes in DELETE DATA, DELETE WHERE, and DELETE templates.
fn content_has_bnode_label(s: &str) -> bool {
    let mut in_str = false;
    let mut str_ch = '"';
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if in_str {
            if c == str_ch && (i == 0 || chars[i - 1] != '\\') {
                in_str = false;
            }
        } else {
            match c {
                '#' => {
                    while i < n && chars[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                '"' | '\'' => {
                    in_str = true;
                    str_ch = c;
                }
                '_' if i + 1 < n && chars[i + 1] == ':' => return true,
                _ => {}
            }
        }
        i += 1;
    }
    false
}

/// Returns `true` if `s` contains an anonymous blank node (`[`) outside of
/// quoted string literals.
///
/// Used to reject anonymous blank nodes in DELETE templates.
fn content_has_anon_bnode(s: &str) -> bool {
    let mut in_str = false;
    let mut str_ch = '"';
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if in_str {
            if c == str_ch && (i == 0 || chars[i - 1] != '\\') {
                in_str = false;
            }
        } else {
            match c {
                '#' => {
                    while i < n && chars[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                '"' | '\'' => {
                    in_str = true;
                    str_ch = c;
                }
                '[' => return true,
                _ => {}
            }
        }
        i += 1;
    }
    false
}

/// Try to consume a case-insensitive keyword at the start of `s`.
/// Returns the remainder if successful, `None` otherwise.
/// Requires a word boundary after the keyword (whitespace, `{`, or end of string).
fn kw<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let s = skip_ws(s);
    let upper: String = s
        .chars()
        .take(word.len())
        .collect::<String>()
        .to_ascii_uppercase();
    if upper != word {
        return None;
    }
    let rest = &s[word.len()..];
    // Require word boundary
    match rest.chars().next() {
        None | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('{') | Some(';') => {
            Some(rest)
        }
        _ => None,
    }
}

/// Parse an IRI `<...>` at the start of `s`.
fn take_iri(s: &str) -> Option<(String, &str)> {
    let s = skip_ws(s);
    let s = s.strip_prefix('<')?;
    let end = s.find('>')?;
    Some((s[..end].to_string(), &s[end + 1..]))
}

/// Extract the content between matching `{` and `}`.
fn take_braced(s: &str) -> Option<(String, &str)> {
    let s = skip_ws(s);
    let s = s.strip_prefix('{')?;
    let mut depth = 1usize;
    let mut end = None;
    let mut in_string = false;
    let mut prev = '\0';
    for (i, c) in s.char_indices() {
        if in_string {
            if c == '"' && prev != '\\' {
                in_string = false;
            }
        } else {
            match c {
                '"' => in_string = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        prev = c;
    }
    let end = end?;
    Some((s[..end].to_string(), &s[end + 1..]))
}

fn parse_one<'a>(
    s: &'a str,
    prefixes: &HashMap<String, String>,
) -> Result<(UpdateOp, &'a str), String> {
    let s = skip_ws(s);
    if s.is_empty() {
        return Err("empty input".to_string());
    }

    // LOAD [SILENT] <url> [INTO GRAPH <graph>]
    if let Some(rest) = kw(s, "LOAD") {
        let (rest, silent) = if let Some(r) = kw(rest, "SILENT") {
            (r, true)
        } else {
            (rest, false)
        };
        let (source, rest) = take_iri(rest).ok_or("expected IRI after LOAD")?;
        let (into, rest) = if let Some(into_rest) = kw(rest, "INTO") {
            let into_rest = kw(into_rest, "GRAPH").ok_or("expected GRAPH after INTO")?;
            let (iri, rest) = take_iri(into_rest).ok_or("expected IRI after INTO GRAPH")?;
            (Some(iri), rest)
        } else {
            (None, rest)
        };
        return Ok((
            UpdateOp::LoadGraph {
                source,
                into,
                silent,
            },
            rest,
        ));
    }

    // INSERT DATA { ... }  |  INSERT { template } WHERE { pattern }
    if let Some(rest) = kw(s, "INSERT") {
        if let Some(data_rest) = kw(rest, "DATA") {
            let (content, rest) = take_braced(data_rest).ok_or("expected { } after INSERT DATA")?;
            if content_has_variable(&content) {
                return Err("variables are not allowed in INSERT DATA".to_string());
            }
            return Ok((
                UpdateOp::InsertData {
                    content,
                    prefixes: prefixes.clone(),
                },
                rest,
            ));
        }
        let (template, rest) = take_braced(rest).ok_or("expected { } after INSERT")?;
        let rest = kw(rest, "WHERE").ok_or("expected WHERE after INSERT { ... }")?;
        let (pattern, rest) = take_braced(rest).ok_or("expected { } after WHERE")?;
        return Ok((
            UpdateOp::InsertWhere {
                template,
                pattern,
                prefixes: prefixes.clone(),
            },
            rest,
        ));
    }

    // DELETE DATA { ... }  |  DELETE WHERE { pattern }  (short form)
    //   |  DELETE { template } WHERE { pattern }
    //   |  DELETE { d } INSERT { i } WHERE { pattern }
    if let Some(rest) = kw(s, "DELETE") {
        if let Some(data_rest) = kw(rest, "DATA") {
            let (content, rest) = take_braced(data_rest).ok_or("expected { } after DELETE DATA")?;
            if content_has_variable(&content) {
                return Err("variables are not allowed in DELETE DATA".to_string());
            }
            if content_has_bnode_label(&content) {
                return Err("blank nodes are not allowed in DELETE DATA".to_string());
            }
            return Ok((
                UpdateOp::DeleteData {
                    content,
                    prefixes: prefixes.clone(),
                },
                rest,
            ));
        }
        // DELETE WHERE { ... } — short form with no explicit template
        if let Some(where_rest) = kw(rest, "WHERE") {
            let (pattern, rest) =
                take_braced(where_rest).ok_or("expected { } after DELETE WHERE")?;
            if content_has_bnode_label(&pattern) {
                return Err("blank nodes are not allowed in DELETE WHERE pattern".to_string());
            }
            return Ok((
                UpdateOp::DeleteWhere {
                    template: pattern.clone(),
                    pattern,
                    prefixes: prefixes.clone(),
                },
                rest,
            ));
        }
        let (delete_template, rest) = take_braced(rest).ok_or("expected { } after DELETE")?;
        if content_has_bnode_label(&delete_template) || content_has_anon_bnode(&delete_template) {
            return Err("blank nodes are not allowed in DELETE template".to_string());
        }
        if let Some(insert_rest) = kw(rest, "INSERT") {
            let (insert_template, rest) =
                take_braced(insert_rest).ok_or("expected { } after INSERT")?;
            let rest = kw(rest, "WHERE").ok_or("expected WHERE after INSERT { ... }")?;
            let (pattern, rest) = take_braced(rest).ok_or("expected { } after WHERE")?;
            return Ok((
                UpdateOp::DeleteInsertWhere {
                    delete_template,
                    insert_template,
                    pattern,
                    prefixes: prefixes.clone(),
                },
                rest,
            ));
        }
        let rest = kw(rest, "WHERE").ok_or("expected WHERE after DELETE { ... }")?;
        let (pattern, rest) = take_braced(rest).ok_or("expected { } after WHERE")?;
        return Ok((
            UpdateOp::DeleteWhere {
                template: delete_template,
                pattern,
                prefixes: prefixes.clone(),
            },
            rest,
        ));
    }

    // WITH <graph> (DELETE { ... })? (INSERT { ... })? (USING ...)* WHERE { ... }
    //
    // The WITH clause specifies the default graph context for the update.
    // The graph IRI is parsed but currently ignored during execution.
    if let Some(rest) = kw(s, "WITH") {
        let (_graph_iri, rest) = take_iri_or_prefixed(rest).ok_or("expected IRI after WITH")?;
        // Optional DELETE clause
        let (delete_template, rest) = if let Some(r) = kw(rest, "DELETE") {
            let (t, r) = take_braced(r).ok_or("expected { } after DELETE")?;
            if content_has_bnode_label(&t) || content_has_anon_bnode(&t) {
                return Err("blank nodes are not allowed in DELETE template".to_string());
            }
            (Some(t), r)
        } else {
            (None, rest)
        };
        // Optional INSERT clause
        let (insert_template, rest) = if let Some(r) = kw(rest, "INSERT") {
            let (t, r) = take_braced(r).ok_or("expected { } after INSERT")?;
            (Some(t), r)
        } else {
            (None, rest)
        };
        // Zero or more USING clauses
        let mut rest = rest;
        while let Some(r) = kw(rest, "USING") {
            let r = kw(r, "NAMED").unwrap_or(r);
            let (_, r) = take_iri_or_prefixed(r).ok_or("expected IRI after USING [NAMED]")?;
            rest = r;
        }
        let rest = kw(rest, "WHERE").ok_or("expected WHERE in WITH...DELETE/INSERT")?;
        let (pattern, rest) = take_braced(rest).ok_or("expected { } after WHERE")?;
        let op = match (delete_template, insert_template) {
            (Some(d), Some(i)) => UpdateOp::DeleteInsertWhere {
                delete_template: d,
                insert_template: i,
                pattern,
                prefixes: prefixes.clone(),
            },
            (Some(d), None) => UpdateOp::DeleteWhere {
                template: d,
                pattern,
                prefixes: prefixes.clone(),
            },
            (None, Some(i)) => UpdateOp::InsertWhere {
                template: i,
                pattern,
                prefixes: prefixes.clone(),
            },
            (None, None) => {
                return Err("expected DELETE or INSERT clause after WITH <iri>".to_string());
            }
        };
        return Ok((op, rest));
    }

    // CLEAR [SILENT] (DEFAULT | NAMED | ALL | GRAPH <iri>)
    if let Some(rest) = kw(s, "CLEAR") {
        let rest = kw(rest, "SILENT").unwrap_or(rest);
        if let Some(rest) = kw(rest, "DEFAULT") {
            return Ok((UpdateOp::ClearDefault, rest));
        }
        if let Some(rest) = kw(rest, "NAMED") {
            return Ok((UpdateOp::ClearNamed, rest));
        }
        if let Some(rest) = kw(rest, "ALL") {
            return Ok((UpdateOp::ClearAll, rest));
        }
        if let Some(rest) = kw(rest, "GRAPH") {
            let (iri, rest) = take_iri(rest).ok_or("expected IRI after CLEAR GRAPH")?;
            return Ok((UpdateOp::ClearGraph(iri), rest));
        }
        return Err("expected DEFAULT, NAMED, ALL, or GRAPH after CLEAR".to_string());
    }

    // DROP [SILENT] (DEFAULT | NAMED | ALL | GRAPH <iri>)
    if let Some(rest) = kw(s, "DROP") {
        let rest = kw(rest, "SILENT").unwrap_or(rest);
        if let Some(rest) = kw(rest, "DEFAULT") {
            return Ok((UpdateOp::DropDefault, rest));
        }
        if let Some(rest) = kw(rest, "NAMED") {
            return Ok((UpdateOp::DropNamed, rest));
        }
        if let Some(rest) = kw(rest, "ALL") {
            return Ok((UpdateOp::DropAll, rest));
        }
        if let Some(rest) = kw(rest, "GRAPH") {
            let (iri, rest) = take_iri(rest).ok_or("expected IRI after DROP GRAPH")?;
            return Ok((UpdateOp::DropGraph(iri), rest));
        }
        return Err("expected DEFAULT, NAMED, ALL, or GRAPH after DROP".to_string());
    }

    // CREATE [SILENT] GRAPH <iri>
    if let Some(rest) = kw(s, "CREATE") {
        let rest = kw(rest, "SILENT").unwrap_or(rest);
        let rest = kw(rest, "GRAPH").ok_or("expected GRAPH after CREATE")?;
        let (iri, rest) = take_iri(rest).ok_or("expected IRI after CREATE GRAPH")?;
        return Ok((UpdateOp::CreateGraph(iri), rest));
    }

    Err(format!(
        "unrecognised update operation at: {}",
        &s[..s.len().min(40)]
    ))
}

pub fn parse_update(input: &str) -> Result<Vec<UpdateOp>, String> {
    let mut ops = Vec::new();
    // Prefixes declared in the request's prologue apply to the whole request
    // (SPARQL 1.1 Update, §29 grammar's `Prologue` production may recur
    // before each `;`-separated operation, but declarations remain in scope
    // for the rest of the request — a later declaration of the same name
    // shadows an earlier one for subsequent operations). Accumulate across
    // the whole call rather than resetting between operations.
    // See [#392](https://github.com/daghovland/rdf-datalog/issues/392).
    let mut prefixes: HashMap<String, String> = HashMap::new();
    // Skip optional prologue (PREFIX / BASE declarations) before first operation.
    let (decls, mut rest) = skip_prologue(input);
    prefixes.extend(decls);
    loop {
        if rest.is_empty() {
            break;
        }
        let (op, tail) = parse_one(rest, &prefixes)?;
        ops.push(op);
        rest = skip_ws(tail);
        if let Some(tail) = rest.strip_prefix(';') {
            // After `;`, skip any prologue before the next operation (or trailing `;`).
            let (decls, tail) = skip_prologue(tail);
            prefixes.extend(decls);
            rest = tail;
            if rest.is_empty() {
                break;
            }
        } else if rest.is_empty() {
            break;
        } else {
            return Err(format!(
                "expected ';' between operations, found: {}",
                &rest[..rest.len().min(40)]
            ));
        }
    }
    Ok(ops)
}

// ── Executor ──────────────────────────────────────────────────────────────────

// ── Prepared operations ───────────────────────────────────────────────────────

/// An `UpdateOp` with its Turtle content already parsed (for Insert/Delete).
///
/// Produced by `prepare_update`; consumed by `apply_prepared_update`.
/// The Turtle parse happens exactly once and the result is shared between
/// log-entry generation and in-memory application.
pub enum PreparedOp {
    InsertData(Datastore),
    DeleteData(Datastore),
    ClearDefault,
    ClearNamed,
    ClearAll,
    ClearGraph(String),
    DropDefault,
    DropNamed,
    DropAll,
    DropGraph(String),
    CreateGraph(String),
    /// WHERE-form update, executed against the live store at apply time.
    ///
    /// Unlike the other variants, the WHERE clause is evaluated lazily in
    /// `apply_prepared_update` rather than at `prepare_update` time, because
    /// solutions depend on the state of the store *after* any preceding ops
    /// in the same request have already been applied. These updates are not
    /// yet written to the changelog.
    PatternUpdate {
        delete_template: Option<String>,
        insert_template: Option<String>,
        pattern: String,
        /// Prefixes declared in the request's own `PREFIX` prologue, seeded
        /// into the synthetic `SELECT * WHERE { ... }` used to evaluate the
        /// pattern and templates. See
        /// [#392](https://github.com/daghovland/rdf-datalog/issues/392).
        prefixes: HashMap<String, String>,
    },
    /// `LOAD [SILENT] <url> [INTO GRAPH <graph>]` — remote fetch required.
    ///
    /// Whether it's an error, a no-op, or a live HTTP fetch depends on the
    /// [`NetworkPolicy`] passed to `apply_prepared_update`.
    ///
    /// Related: [#119](https://github.com/daghovland/rdf-datalog/issues/119)
    LoadGraph {
        source: String,
        into: Option<String>,
        silent: bool,
    },
}

impl PreparedOp {
    /// `CLEAR`/`DROP` ops, which [`apply_prepared_update_with_options`]
    /// applies eagerly, flushing the buffered delta before them (#782).
    fn is_eager(&self) -> bool {
        matches!(
            self,
            PreparedOp::ClearDefault
                | PreparedOp::ClearNamed
                | PreparedOp::ClearAll
                | PreparedOp::ClearGraph(_)
                | PreparedOp::DropDefault
                | PreparedOp::DropNamed
                | PreparedOp::DropAll
                | PreparedOp::DropGraph(_)
        )
    }
}

/// An update that [`apply_prepared_update_with_options`] applied to the
/// live store, kept so the caller can still undo it as a whole.
///
/// Callers undo it with [`Self::roll_back`] when a check that runs after
/// the apply fails: the `owl:Nothing` constraint check, or writing the
/// request's changelog entries. The changelog is written only after the
/// update has been applied and checked, so a rejected request never
/// reaches it. See [#877](https://github.com/daghovland/rdf-datalog/issues/877).
pub struct AppliedUpdate {
    /// Base quads this request added that were not already base quads.
    pub net_inserts: Vec<ingress::Quad>,
    /// Quads this request deleted (not counting `CLEAR`/`DROP`).
    pub net_deletes: Vec<ingress::Quad>,
    /// Store state before the request, kept only for requests with an
    /// eager `CLEAR`/`DROP`, whose effect `net_inserts`/`net_deletes` do not
    /// record.
    snapshot: Option<Datastore>,
}

impl fmt::Debug for AppliedUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppliedUpdate")
            .field("net_inserts", &self.net_inserts)
            .field("net_deletes", &self.net_deletes)
            .field("has_snapshot", &self.snapshot.is_some())
            .finish()
    }
}

impl AppliedUpdate {
    /// Undo the whole request: restore the pre-request snapshot if there
    /// is one, otherwise apply the inverse net delta (through `reasoner`,
    /// if present, so derived facts follow).
    ///
    /// The pre-request state was consistent, so a contradiction while
    /// undoing indicates a bug; it is returned as [`UpdateError::Other`].
    pub fn roll_back(
        self,
        store: &mut Datastore,
        reasoner: Option<&mut IncrementalReasoner>,
    ) -> Result<(), UpdateError> {
        if let Some(snapshot) = self.snapshot {
            return restore_snapshot(store, snapshot, reasoner);
        }
        match reasoner {
            Some(r) => apply_reasoner_delta(r, store, &self.net_inserts, &self.net_deletes)
                .map_err(|e| UpdateError::Other(e.to_string())),
            None => {
                for &q in &self.net_inserts {
                    store.remove_quad(q);
                }
                for &q in &self.net_deletes {
                    store.add_quad(q);
                }
                Ok(())
            }
        }
    }
}

/// Replace `store` with `snapshot` (taken before the request) and rebuild
/// `reasoner`'s bookkeeping from the restored base facts. The generation
/// still moves forward, so ETags never repeat.
fn restore_snapshot(
    store: &mut Datastore,
    snapshot: Datastore,
    reasoner: Option<&mut IncrementalReasoner>,
) -> Result<(), UpdateError> {
    let generation = store.generation;
    *store = snapshot;
    store.generation = generation + 1;
    if let Some(r) = reasoner {
        r.rebuild_from_base(store).map_err(|e| {
            UpdateError::Other(format!(
                "failed to restore the pre-request state (store may be inconsistent): {e}"
            ))
        })?;
    }
    Ok(())
}

/// Parse `ops`, build WAL entries, and return prepared ops ready for apply.
///
/// This is the first half of the update path.  Call it while holding the store
/// read lock so that ClearNamed/ClearAll entries enumerate the correct graphs.
/// Then write the returned `LogEntry` values to the changelog, and finally call
/// `apply_prepared_update` to mutate the in-memory store.
pub fn prepare_update(
    dataset: &str,
    store: &Datastore,
    ops: Vec<UpdateOp>,
) -> Result<(Vec<PreparedOp>, Vec<LogEntry>), String> {
    let mut prepared = Vec::with_capacity(ops.len());
    let mut entries = Vec::new();

    for op in ops {
        match op {
            UpdateOp::InsertData { content, prefixes } => {
                let tmp = parse_turtle_content(&content, &prefixes)?;
                let graph_ids: Vec<GraphElementId> =
                    tmp.named_graphs.triple_id_index.keys().copied().collect();
                for gid in graph_ids {
                    let graph = tmp_graph_iri(&tmp, gid);
                    for q in tmp.named_graphs.get_graph(gid).collect::<Vec<_>>() {
                        entries.push(LogEntry::InsertQuad {
                            dataset: dataset.to_owned(),
                            graph: graph.clone(),
                            s: to_repr(tmp.resources.get_graph_element(q.subject)),
                            p: to_repr(tmp.resources.get_graph_element(q.predicate)),
                            o: to_repr(tmp.resources.get_graph_element(q.obj)),
                        });
                    }
                }
                prepared.push(PreparedOp::InsertData(tmp));
            }
            UpdateOp::DeleteData { content, prefixes } => {
                let tmp = parse_turtle_content(&content, &prefixes)?;
                let graph_ids: Vec<GraphElementId> =
                    tmp.named_graphs.triple_id_index.keys().copied().collect();
                for gid in graph_ids {
                    let graph = tmp_graph_iri(&tmp, gid);
                    for q in tmp.named_graphs.get_graph(gid).collect::<Vec<_>>() {
                        entries.push(LogEntry::DeleteQuad {
                            dataset: dataset.to_owned(),
                            graph: graph.clone(),
                            s: to_repr(tmp.resources.get_graph_element(q.subject)),
                            p: to_repr(tmp.resources.get_graph_element(q.predicate)),
                            o: to_repr(tmp.resources.get_graph_element(q.obj)),
                        });
                    }
                }
                prepared.push(PreparedOp::DeleteData(tmp));
            }
            UpdateOp::ClearDefault => {
                entries.push(LogEntry::ClearGraph {
                    dataset: dataset.to_owned(),
                    graph: None,
                });
                prepared.push(PreparedOp::ClearDefault);
            }
            UpdateOp::DropDefault => {
                entries.push(LogEntry::ClearGraph {
                    dataset: dataset.to_owned(),
                    graph: None,
                });
                prepared.push(PreparedOp::DropDefault);
            }
            UpdateOp::ClearGraph(ref iri) => {
                entries.push(LogEntry::ClearGraph {
                    dataset: dataset.to_owned(),
                    graph: Some(iri.clone()),
                });
                prepared.push(PreparedOp::ClearGraph(iri.clone()));
            }
            UpdateOp::DropGraph(ref iri) => {
                entries.push(LogEntry::ClearGraph {
                    dataset: dataset.to_owned(),
                    graph: Some(iri.clone()),
                });
                prepared.push(PreparedOp::DropGraph(iri.clone()));
            }
            UpdateOp::ClearNamed => {
                collect_named_graph_entries(dataset, store, &mut entries);
                prepared.push(PreparedOp::ClearNamed);
            }
            UpdateOp::DropNamed => {
                collect_named_graph_entries(dataset, store, &mut entries);
                prepared.push(PreparedOp::DropNamed);
            }
            UpdateOp::ClearAll => {
                entries.push(LogEntry::ClearGraph {
                    dataset: dataset.to_owned(),
                    graph: None,
                });
                collect_named_graph_entries(dataset, store, &mut entries);
                prepared.push(PreparedOp::ClearAll);
            }
            UpdateOp::DropAll => {
                entries.push(LogEntry::ClearGraph {
                    dataset: dataset.to_owned(),
                    graph: None,
                });
                collect_named_graph_entries(dataset, store, &mut entries);
                prepared.push(PreparedOp::DropAll);
            }
            UpdateOp::CreateGraph(iri) => {
                prepared.push(PreparedOp::CreateGraph(iri));
                // No quads added; nothing to log.
            }
            UpdateOp::LoadGraph {
                source,
                into,
                silent,
            } => {
                // Defer network-policy enforcement to apply_prepared_update so the
                // policy is evaluated at execution time rather than parse time.
                prepared.push(PreparedOp::LoadGraph {
                    source,
                    into,
                    silent,
                });
            }
            UpdateOp::InsertWhere {
                template,
                pattern,
                prefixes,
            } => {
                // Not yet logged for persistence.
                prepared.push(PreparedOp::PatternUpdate {
                    delete_template: None,
                    insert_template: Some(template),
                    pattern,
                    prefixes,
                });
            }
            UpdateOp::DeleteWhere {
                template,
                pattern,
                prefixes,
            } => {
                // Not yet logged for persistence.
                prepared.push(PreparedOp::PatternUpdate {
                    delete_template: Some(template),
                    insert_template: None,
                    pattern,
                    prefixes,
                });
            }
            UpdateOp::DeleteInsertWhere {
                delete_template,
                insert_template,
                pattern,
                prefixes,
            } => {
                // Not yet logged for persistence.
                prepared.push(PreparedOp::PatternUpdate {
                    delete_template: Some(delete_template),
                    insert_template: Some(insert_template),
                    pattern,
                    prefixes,
                });
            }
        }
    }

    Ok((prepared, entries))
}

/// The `graph` value to log for `LogEntry::InsertQuad`/`DeleteQuad` when a
/// quad came from graph id `gid` in a temporary (`tmp`) datastore parsed
/// from `INSERT DATA`/`DELETE DATA` content: `None` for the default graph,
/// `Some(iri)` for a named graph (e.g. from a `GRAPH <iri> { ... }` block,
/// see [#404](https://github.com/daghovland/rdf-datalog/issues/404)).
fn tmp_graph_iri(tmp: &Datastore, gid: GraphElementId) -> Option<String> {
    if gid == DEFAULT_GRAPH_ELEMENT_ID {
        None
    } else {
        tmp.resources
            .get_named_resource(gid)
            .map(|iri| iri.0.clone())
    }
}

fn collect_named_graph_entries(dataset: &str, store: &Datastore, entries: &mut Vec<LogEntry>) {
    let ids: Vec<_> = store
        .named_graphs
        .triple_id_index
        .keys()
        .copied()
        .filter(|&id| id != DEFAULT_GRAPH_ELEMENT_ID)
        .collect();
    for id in ids {
        if let Some(iri_ref) = store.resources.get_named_resource(id) {
            entries.push(LogEntry::ClearGraph {
                dataset: dataset.to_owned(),
                graph: Some(iri_ref.0.clone()),
            });
        }
    }
}

/// Resolve a graph id from a temporary (`tmp`) datastore into the
/// corresponding graph id in `store`, interning the graph's own resource
/// (e.g. its IRI) into `store` if it hasn't been seen there before. The
/// default graph always maps to the default graph in both stores.
fn resolve_tmp_graph_id(
    store: &mut Datastore,
    tmp: &Datastore,
    tmp_graph_id: GraphElementId,
) -> GraphElementId {
    if tmp_graph_id == DEFAULT_GRAPH_ELEMENT_ID {
        DEFAULT_GRAPH_ELEMENT_ID
    } else {
        let elem = tmp.resources.get_graph_element(tmp_graph_id).clone();
        store.resources.add_resource(elem)
    }
}

/// Translate quads from a temporary datastore — from every graph it holds,
/// default or named (e.g. from a `GRAPH <iri> { ... }` block inside
/// `INSERT DATA`/`DELETE DATA`, see [#404](https://github.com/daghovland/rdf-datalog/issues/404))
/// — into the IDs of the main `store`, interning any new resources
/// (including named-graph IRIs). The quads are NOT inserted into `store` —
/// the caller decides what to do with them, and each quad's `triple_id`
/// carries the graph it belongs to in `store`'s ID space.
pub(crate) fn translate_to_main_ids(store: &mut Datastore, tmp: &Datastore) -> Vec<ingress::Quad> {
    let graph_ids: Vec<GraphElementId> = tmp.named_graphs.triple_id_index.keys().copied().collect();
    let mut result = Vec::new();
    for tmp_graph_id in graph_ids {
        let main_graph_id = resolve_tmp_graph_id(store, tmp, tmp_graph_id);
        for q in tmp.named_graphs.get_graph(tmp_graph_id).collect::<Vec<_>>() {
            let s = store
                .resources
                .add_resource(tmp.resources.get_graph_element(q.subject).clone());
            let p = store
                .resources
                .add_resource(tmp.resources.get_graph_element(q.predicate).clone());
            let o = store
                .resources
                .add_resource(tmp.resources.get_graph_element(q.obj).clone());
            result.push(ingress::Quad {
                triple_id: main_graph_id,
                subject: s,
                predicate: p,
                obj: o,
            });
        }
    }
    result
}

/// Apply pre-parsed ops to the store.  No Turtle re-parsing.
///
/// Uses a **collect-then-apply** strategy for atomicity: `InsertData`,
/// `DeleteData`, and `PatternUpdate` mutations are buffered into
/// `pending_inserts` / `pending_deletes` and don't touch the live store
/// immediately. If any operation returns an error (e.g. a rejected
/// `LOAD`), the function returns immediately; any buffered-but-not-yet-
/// flushed inserts/deletes never reach the live store, so they are
/// effectively rolled back. Ops already flushed by an earlier `CLEAR`/
/// `DROP` in the same request (see below) are undone by restoring a
/// snapshot of the store taken before the request (see
/// [#877](https://github.com/daghovland/rdf-datalog/issues/877)).
///
/// `PatternUpdate` WHERE clauses evaluate against a clone of the live store
/// with the pending delta applied so they see inserts/deletes from earlier
/// ops in the same request (SPARQL 1.1 Update §3.1.3).
///
/// `CLEAR`, `DROP`, and `CREATE` are applied eagerly (they cannot fail) as
/// each op is reached in the loop. To preserve SPARQL 1.1 Update's
/// sequential-operation semantics (§3.1.3: "each update operation ... is
/// evaluated in turn") when an eager op is interleaved with buffered ones,
/// the buffered delta accumulated *so far* is flushed to the live store
/// (via [`flush_pending_delta`]) immediately before each eager `CLEAR`/
/// `DROP`, and again after the loop for whatever remains buffered. This
/// means a request with no `CLEAR`/`DROP` at all flushes exactly once, at
/// the end, exactly as before this scheme was introduced — only a request
/// that actually mixes `CLEAR`/`DROP` with buffered ops pays for extra
/// flushes (and extra reasoner calls, one per flush rather than one for
/// the whole request). See [#782](https://github.com/daghovland/rdf-datalog/issues/782),
/// which found the previous scheme — buffering `InsertData`/`DeleteData`/
/// `PatternUpdate` across the *entire* request while applying `CLEAR`/
/// `DROP` eagerly mid-loop — let a `CLEAR` see a buffered-but-not-yet-
/// applied insert's *absence*, so `INSERT DATA { x } ; CLEAR DEFAULT`
/// incorrectly left `x` present (the eager `CLEAR` ran against an empty
/// store, and the buffered insert of `x` was only applied afterward, with
/// nothing left to remove it).
///
/// A naive alternative — moving `CLEAR`/`DROP` into the `pending_deletes`
/// buffer so it participates in the same end-of-loop net-delta set
/// arithmetic as other ops — was considered and rejected: see
/// [#774](https://github.com/daghovland/rdf-datalog/pull/774)'s provenance
/// summary (`provenance/summaries/pr-774.ttl`, `agp:alternative`), which
/// found that `CLEAR DEFAULT ; INSERT DATA { same triple }` must still end
/// with the triple inserted, which batching `CLEAR` into `pending_deletes`
/// would get wrong (it would cancel against the reinsert instead of
/// preceding it). The flush-before-each-eager-op scheme above satisfies
/// both: a `CLEAR`/`DROP` always sees the buffered delta that precedes it
/// already applied, so it is purely about *order*, never a competing
/// cancellation in the same net-delta arithmetic.
///
/// When `reasoner` is `Some`, the reasoner is called once per flush (see
/// above) with that flush's net delta, to prevent transient wrong
/// inferences within a single flush.
///
/// Fixes: [#114](https://github.com/daghovland/rdf-datalog/issues/114),
///        [#126](https://github.com/daghovland/rdf-datalog/issues/126)
///
/// `network` controls how `LOAD` operations are handled.
///
/// Remove every base quad in each of `graph_ids` from `store`, routing the
/// removal through `reasoner` (if present) so derived facts that depended
/// on those base quads -- even ones living in a *different* graph -- are
/// correctly retracted too.
///
/// Only base (extensional) quads are deleted
/// ([#888](https://github.com/daghovland/rdf-datalog/issues/888)). Derived
/// quads in the cleared graphs are never deleted directly: those that lose
/// their support go through reasoner maintenance, and those still derivable
/// stay, so a graph that rules derive into can be non-empty afterwards.
///
/// Mirrors `graph_store::gsp_delete_inner`'s handling of the semantically
/// equivalent Graph Store Protocol `DELETE`: a bare `Datastore::remove_graph`
/// only removes that graph's own physical quads, which happens to look
/// consistent when a rule's derived facts share a graph with their
/// supporting base facts (both get wiped together), but silently orphans a
/// derived fact landing in a *different* graph (e.g. the common
/// extensional-data-in-a-named-graph / derived-facts-in-the-default-graph
/// shape), since the reasoner's own bookkeeping is never told the graph was
/// cleared. All `graph_ids` are collected into a single delta and applied in
/// one `apply_reasoner_delta` call (rather than one call per graph) so a
/// rule deriving across the cleared graphs doesn't see a partially-cleared
/// intermediate state.
///
/// `CLEAR`/`DROP` have no separate graph-existence bookkeeping to restore
/// afterward: [`Datastore::named_graph_exists`] is itself quad-presence
/// based (except for the always-existing default graph), so removing the
/// quads *is* the whole operation at the storage level, with or without a
/// reasoner.
///
/// See [#591](https://github.com/daghovland/rdf-datalog/issues/591).
fn clear_graphs_through_reasoner(
    store: &mut Datastore,
    reasoner: Option<&mut IncrementalReasoner>,
    graph_ids: &[GraphElementId],
) -> Result<(), UpdateError> {
    match reasoner {
        Some(r) => {
            let quads = extensional_graph_quads(store, graph_ids);
            apply_reasoner_delta(r, store, &quads, &[]).map_err(|e| match e {
                DeltaError::Contradiction(m) => UpdateError::Contradiction(m),
                DeltaError::RollbackFailed(m) => UpdateError::Other(m),
            })?;
            // `apply_deletions` (called by `apply_reasoner_delta` above)
            // removes quads via the `QuadTable`-level `remove_quad`
            // directly, bypassing `Datastore::remove_quad`'s generation
            // bump -- unlike the `store.remove_graph` call in the `None`
            // branch below, which does bump it via `Datastore::remove_graph`.
            // A request that is *only* a CLEAR/DROP (no other net
            // inserts/deletes) would otherwise leave `store.generation`
            // unchanged, silently defeating the If-Match ETag check and a
            // transaction's optimistic-concurrency generation check.
            store.generation += 1;
            Ok(())
        }
        None => {
            for &id in graph_ids {
                store.remove_graph(id);
            }
            Ok(())
        }
    }
}

/// Flush `pending_inserts`/`pending_deletes` to the live store using set
/// semantics (a quad both inserted and deleted since the last flush is a
/// net no-op), then clear both buffers. Deletions are applied before
/// insertions so the reasoner's re-derivation step in `apply_deletions`
/// sees the correct base state. Returns the `(net_inserts, net_deletes)`
/// actually applied by this flush, which [`apply_prepared_update_with_options`]
/// accumulates across all flushes in a request for its own return value.
///
/// Called both immediately before each eager `CLEAR`/`DROP` op (so it sees
/// every buffered op that textually precedes it already applied — see
/// [#782](https://github.com/daghovland/rdf-datalog/issues/782)) and once
/// more after the op loop finishes, for whatever remains buffered.
fn flush_pending_delta(
    store: &mut Datastore,
    reasoner: Option<&mut IncrementalReasoner>,
    pending_inserts: &mut Vec<ingress::Quad>,
    pending_deletes: &mut Vec<ingress::Quad>,
) -> Result<(Vec<ingress::Quad>, Vec<ingress::Quad>), UpdateError> {
    let delete_set: HashSet<ingress::Quad> = pending_deletes.iter().copied().collect();

    // Only delete base facts that exist in the live store: deleting a quad
    // that is only derived is a no-op (#888).
    let net_deletes: Vec<_> = delete_set
        .iter()
        .copied()
        .filter(|q| is_deletable(store, q))
        .collect();
    for &q in &net_deletes {
        store.remove_quad(q);
    }

    // Only insert quads not cancelled by a matching delete, and not already
    // base facts: a re-asserted base fact is no change, and listing it here
    // would make a rollback of this request delete it (#877).
    let net_inserts: Vec<_> = pending_inserts
        .iter()
        .copied()
        .filter(|q| !delete_set.contains(q) && !store.named_graphs.is_extensional(q))
        .collect();
    for &q in &net_inserts {
        store.add_quad(q);
    }

    if let Some(r) = reasoner {
        apply_reasoner_delta(r, store, &net_deletes, &net_inserts).map_err(|e| match e {
            DeltaError::Contradiction(m) => UpdateError::Contradiction(m),
            DeltaError::RollbackFailed(m) => UpdateError::Other(m),
        })?;
    }

    pending_inserts.clear();
    pending_deletes.clear();
    Ok((net_inserts, net_deletes))
}

/// Returns the [`AppliedUpdate`], which callers such as [`crate::query`]
/// use to roll the whole request back if a later check (e.g. `owl:Nothing`
/// instances, or writing the changelog) fails.
///
/// Related: [#127](https://github.com/daghovland/rdf-datalog/issues/127),
/// [#877](https://github.com/daghovland/rdf-datalog/issues/877)
pub fn apply_prepared_update(
    store: &mut Datastore,
    ops: Vec<PreparedOp>,
    reasoner: Option<&mut IncrementalReasoner>,
    network: NetworkPolicy,
) -> Result<AppliedUpdate, UpdateError> {
    apply_prepared_update_with_options(store, ops, reasoner, network, false)
}

/// Same as [`apply_prepared_update`], with an additional `allow_loopback` knob
/// for `LOAD`'s SSRF preflight (an escape hatch for loopback addresses,
/// intended for test code only — see the module's SSRF helpers).
///
/// `allow_loopback` must only be `true` from test code that needs `LOAD` to
/// reach a wiremock server bound to `127.0.0.1`/`::1`. Every production call
/// path goes through [`apply_prepared_update`], which always passes `false`.
///
/// The request is atomic (SPARQL 1.1 Update §2.2: "Each request SHOULD be
/// treated atomically"): on any error, the live store and `reasoner` are
/// back in their pre-request state. A request without `CLEAR`/`DROP`
/// touches the live store only in its single final flush, which
/// [`apply_reasoner_delta`] rolls back itself. A request with an eager
/// `CLEAR`/`DROP` flushes more than once, so the store is cloned before
/// it starts and restored on error. The clone is also kept in the returned
/// [`AppliedUpdate`], for [`AppliedUpdate::roll_back`]. See
/// [#877](https://github.com/daghovland/rdf-datalog/issues/877).
pub fn apply_prepared_update_with_options(
    store: &mut Datastore,
    ops: Vec<PreparedOp>,
    mut reasoner: Option<&mut IncrementalReasoner>,
    network: NetworkPolicy,
    allow_loopback: bool,
) -> Result<AppliedUpdate, UpdateError> {
    let snapshot = ops.iter().any(PreparedOp::is_eager).then(|| store.clone());
    match apply_ops(store, ops, reasoner.as_deref_mut(), network, allow_loopback) {
        Ok((net_inserts, net_deletes)) => Ok(AppliedUpdate {
            net_inserts,
            net_deletes,
            snapshot,
        }),
        Err(e) => {
            if let Some(snapshot) = snapshot {
                restore_snapshot(store, snapshot, reasoner).map_err(|restore_err| {
                    UpdateError::Other(format!("{restore_err} (original error: {e})"))
                })?;
            }
            Err(e)
        }
    }
}

/// The op loop of [`apply_prepared_update_with_options`], without its
/// whole-request rollback. Returns the accumulated `(net_inserts,
/// net_deletes)` of every flush.
fn apply_ops(
    store: &mut Datastore,
    ops: Vec<PreparedOp>,
    mut reasoner: Option<&mut IncrementalReasoner>,
    network: NetworkPolicy,
    allow_loopback: bool,
) -> Result<(Vec<ingress::Quad>, Vec<ingress::Quad>), UpdateError> {
    // Pending delta: buffered across all INSERT DATA / DELETE DATA /
    // PatternUpdate ops.  Nothing touches the live store for these
    // operations until all ops succeed, ensuring that a later failure
    // (e.g. a rejected LOAD) leaves the live store unmodified.
    let mut pending_inserts: Vec<ingress::Quad> = Vec::new();
    let mut pending_deletes: Vec<ingress::Quad> = Vec::new();

    // Accumulated across every flush in this request (see
    // `flush_pending_delta`'s doc comment) -- this is the function's own
    // return value, used by callers such as `crate::query` to roll back a
    // transaction. A request with no `CLEAR`/`DROP` flushes exactly once,
    // at the end, so these just become that single flush's result, as
    // before this scheme was introduced.
    let mut total_net_inserts: Vec<ingress::Quad> = Vec::new();
    let mut total_net_deletes: Vec<ingress::Quad> = Vec::new();

    for op in ops {
        match op {
            PreparedOp::InsertData(tmp) => {
                // Intern resources into live store (so IDs are valid there)
                // but buffer the quads rather than writing to named_graphs.
                let quads = translate_to_main_ids(store, &tmp);
                pending_inserts.extend(quads);
            }
            PreparedOp::DeleteData(tmp) => {
                let quads = translate_to_main_ids(store, &tmp);
                // Keep only base facts of the live store (#888) OR quads
                // already in pending_inserts so that an insert-then-delete in
                // the same request works correctly.
                let existing: Vec<_> = quads
                    .into_iter()
                    .filter(|q| is_deletable(store, q) || pending_inserts.contains(q))
                    .collect();
                pending_deletes.extend(existing);
            }
            PreparedOp::ClearDefault | PreparedOp::DropDefault => {
                let (ni, nd) = flush_pending_delta(
                    store,
                    reasoner.as_deref_mut(),
                    &mut pending_inserts,
                    &mut pending_deletes,
                )?;
                total_net_inserts.extend(ni);
                total_net_deletes.extend(nd);
                clear_graphs_through_reasoner(
                    store,
                    reasoner.as_deref_mut(),
                    &[DEFAULT_GRAPH_ELEMENT_ID],
                )?;
            }
            PreparedOp::ClearAll | PreparedOp::DropAll => {
                let (ni, nd) = flush_pending_delta(
                    store,
                    reasoner.as_deref_mut(),
                    &mut pending_inserts,
                    &mut pending_deletes,
                )?;
                total_net_inserts.extend(ni);
                total_net_deletes.extend(nd);
                let ids: Vec<_> = store.named_graphs.triple_id_index.keys().copied().collect();
                clear_graphs_through_reasoner(store, reasoner.as_deref_mut(), &ids)?;
            }
            PreparedOp::ClearNamed | PreparedOp::DropNamed => {
                let (ni, nd) = flush_pending_delta(
                    store,
                    reasoner.as_deref_mut(),
                    &mut pending_inserts,
                    &mut pending_deletes,
                )?;
                total_net_inserts.extend(ni);
                total_net_deletes.extend(nd);
                let ids: Vec<_> = store
                    .named_graphs
                    .triple_id_index
                    .keys()
                    .copied()
                    .filter(|&id| id != DEFAULT_GRAPH_ELEMENT_ID)
                    .collect();
                clear_graphs_through_reasoner(store, reasoner.as_deref_mut(), &ids)?;
            }
            PreparedOp::ClearGraph(iri) | PreparedOp::DropGraph(iri) => {
                let (ni, nd) = flush_pending_delta(
                    store,
                    reasoner.as_deref_mut(),
                    &mut pending_inserts,
                    &mut pending_deletes,
                )?;
                total_net_inserts.extend(ni);
                total_net_deletes.extend(nd);
                if let Some(id) = store.lookup_named_graph_id(&iri) {
                    clear_graphs_through_reasoner(store, reasoner.as_deref_mut(), &[id])?;
                }
            }
            PreparedOp::CreateGraph(iri) => {
                let elem = GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(iri)));
                store.resources.add_resource(elem);
            }
            PreparedOp::PatternUpdate {
                delete_template,
                insert_template,
                pattern,
                prefixes,
            } => {
                // Build a view of the store with the pending delta applied so
                // that the WHERE clause sees inserts/deletes from earlier ops
                // in this request (SPARQL 1.1 Update §3.1.3).
                let mut view = store.clone();
                for &q in &pending_inserts {
                    view.named_graphs.add_quad(q);
                }
                for &q in &pending_deletes {
                    view.named_graphs.remove_quad(q);
                }

                // Evaluate WHERE against the view to get solution bindings.
                let rows = eval_where_pattern(&view, &pattern, &prefixes)?;

                // Materialise DELETE and INSERT templates from the bindings.
                let to_delete = match delete_template.as_deref() {
                    Some(template) => {
                        let triples = parse_template(template, &prefixes)?;
                        materialise_template(&triples, &rows)
                    }
                    None => Vec::new(),
                };
                let to_insert = match insert_template.as_deref() {
                    Some(template) => {
                        let triples = parse_template(template, &prefixes)?;
                        materialise_template(&triples, &rows)
                    }
                    None => Vec::new(),
                };

                // Intern resources into the live store (not the view) so that
                // the returned IDs are valid in the live store, then buffer.
                for (s, p, o) in to_delete {
                    let quad = ground_quad(store, s, p, o);
                    pending_deletes.push(quad);
                }
                for (s, p, o) in to_insert {
                    let quad = ground_quad(store, s, p, o);
                    pending_inserts.push(quad);
                }
            }
            PreparedOp::LoadGraph {
                source,
                into,
                silent,
            } => match network {
                NetworkPolicy::Deny => {
                    if !silent {
                        // Since inserts/deletes are buffered, returning Err here
                        // leaves the live store unmodified.
                        return Err(format!(
                            "LOAD <{source}> was rejected: remote network access is disabled. \
                             Start the server with --network=allow to enable remote loading. \
                             See https://github.com/daghovland/rdf-datalog/issues/119"
                        )
                        .into());
                    }
                    // LOAD SILENT: fail silently per the SPARQL Update spec.
                }
                NetworkPolicy::Ignore => {
                    // Silent no-op regardless of SILENT flag.
                }
                NetworkPolicy::Allow | NetworkPolicy::AllowList(_) => {
                    // SSRF warning: `source` originates from the SPARQL LOAD statement.
                    // Only enable NetworkPolicy::Allow in environments where all SPARQL
                    // clients are trusted to prevent Server-Side Request Forgery (SSRF).
                    // AllowList further restricts fetches to URLs that start with one of
                    // the configured prefixes; SSRF hardening still applies on top.
                    let fetch_result =
                        maybe_block_in_place(|| fetch_rdf(&source, &network, allow_loopback));
                    match fetch_result {
                        Err(e) => {
                            if !silent {
                                return Err(format!("LOAD <{source}> failed: {e}").into());
                            }
                            // LOAD SILENT: suppress network errors per SPARQL 1.1 Update spec.
                        }
                        Ok((bytes, content_type)) => {
                            // `load_fetched` only parses and interns -- it
                            // does not write quads into `store` directly, so
                            // the loaded data flows through the same
                            // pending_inserts buffer (and therefore the same
                            // end-of-request `apply_reasoner_delta` call) as
                            // every other insert-producing op in this
                            // function. Writing straight to `store` here
                            // would bypass the active reasoner the same way
                            // CLEAR/DROP did before #774 -- see #775.
                            let parse_result = load_fetched(
                                store,
                                &bytes,
                                &content_type,
                                into.as_deref(),
                                &source,
                            );
                            match parse_result {
                                Ok(quads) => pending_inserts.extend(quads),
                                Err(e) if !silent => return Err(e.into()),
                                Err(_) => {
                                    // LOAD SILENT: suppress parse/format
                                    // errors per the SPARQL 1.1 Update spec.
                                }
                            }
                        }
                    }
                }
            },
        }
    }

    // Final flush: whatever is still buffered after the last eager
    // CLEAR/DROP (or everything, if this request had none at all). On a
    // genuine Contradiction, `apply_reasoner_delta` (called inside
    // `flush_pending_delta`) rolls the delta back and rebuilds a
    // consistent closure before returning — see
    // https://github.com/daghovland/rdf-datalog/issues/301.
    let (net_inserts, net_deletes) =
        flush_pending_delta(store, reasoner, &mut pending_inserts, &mut pending_deletes)?;
    total_net_inserts.extend(net_inserts);
    total_net_deletes.extend(net_deletes);

    Ok((total_net_inserts, total_net_deletes))
}

// ── WHERE-form pattern updates ────────────────────────────────────────────────
//
// `INSERT { ... } WHERE { ... }`, `DELETE { ... } WHERE { ... }`, and the
// combined `DELETE { ... } INSERT { ... } WHERE { ... }` form.
//
// These are evaluated by wrapping the WHERE clause text in a synthetic
// `SELECT * WHERE { ... }` query and reusing the `sparql_parser` query
// executor to obtain solution bindings, then materialising the DELETE/INSERT
// templates (themselves parsed as a bare BGP) once per solution row.
//
// Not yet logged to the changelog for persistence.

/// Parse `pattern` as the WHERE clause of a `SELECT * WHERE { pattern }`
/// query and execute it against `store`, returning the solution rows.
///
/// `prefixes` seeds the parser's [`ParserContext`] so that prefixed names
/// declared in the update request's own `PREFIX` prologue resolve here too
/// (see [#392](https://github.com/daghovland/rdf-datalog/issues/392)) —
/// without it, every prefixed name in the pattern would fail to resolve,
/// since the synthetic query text itself carries no `PREFIX` declarations.
fn eval_where_pattern(
    store: &Datastore,
    pattern: &str,
    prefixes: &HashMap<String, String>,
) -> Result<Vec<SolutionRow>, String> {
    let query_text = format!("SELECT * WHERE {{ {pattern} }}");
    let mut ctx = ParserContext {
        prefixes: prefixes.clone(),
        base: None,
    };
    let (_, query) = parse_query(&query_text, &mut ctx).map_err(|e| {
        // Use the caller's own `prefixes` map (not `ctx.prefixes`) so this
        // closure doesn't need to re-borrow `ctx` -- see `ParseFailureInfo`'s
        // doc comment (issue #747) for why that would conflict with `e`'s
        // borrow.
        match ParseFailureInfo::from_nom_err(&e) {
            Some(f) => format!(
                "WHERE clause {}",
                describe_parse_error(&query_text, &f, prefixes)
            ),
            None => format!("WHERE clause parse error: {e:?}"),
        }
    })?;
    match execute(&query, store, NetworkPolicy::Deny)
        .map_err(|e| format!("WHERE clause execution error: {e}"))?
    {
        QueryResult::Select(select_result) => Ok(select_result.rows),
        other => Err(format!(
            "WHERE clause did not evaluate to a solution sequence: {:?}",
            std::mem::discriminant(&other)
        )),
    }
}

/// Parse a DELETE/INSERT template as a bare Basic Graph Pattern and return
/// its triple patterns, by wrapping it the same way as a WHERE clause.
///
/// `prefixes` seeds the parser's [`ParserContext`]; see
/// [`eval_where_pattern`]'s doc comment.
fn parse_template(
    template: &str,
    prefixes: &HashMap<String, String>,
) -> Result<Vec<TriplePattern>, String> {
    let query_text = format!("SELECT * WHERE {{ {template} }}");
    let mut ctx = ParserContext {
        prefixes: prefixes.clone(),
        base: None,
    };
    let (_, query) = parse_query(&query_text, &mut ctx).map_err(|e| {
        // See `eval_where_pattern` above (issue #747).
        match ParseFailureInfo::from_nom_err(&e) {
            Some(f) => format!(
                "template {}",
                describe_parse_error(&query_text, &f, prefixes)
            ),
            None => format!("template parse error: {e:?}"),
        }
    })?;
    let where_clause = match query {
        Query::Select { where_clause, .. } => where_clause,
        _ => return Err("template did not parse as a graph pattern".to_string()),
    };
    let mut patterns = Vec::new();
    for component in where_clause {
        match component {
            QueryComponent::BGP(triples) => patterns.extend(triples),
            other => {
                return Err(format!(
                    "unsupported construct in DELETE/INSERT template: {:?}",
                    std::mem::discriminant(&other)
                ));
            }
        }
    }
    Ok(patterns)
}

/// Resolve a template `Term` against a solution row, returning `None` if the
/// term is an unbound variable (in which case the ground triple is skipped).
fn resolve_term(term: &Term, row: &SolutionRow) -> Option<GraphElement> {
    match term {
        Term::Constant(elem) => Some(elem.clone()),
        Term::Variable(name) => row.get(name).cloned(),
        // RDF 1.2 triple terms in UPDATE templates are out of scope for
        // phase R3 (#146, epic #143); skip rather than emit something wrong.
        Term::TripleTerm(_) => None,
    }
}

/// Materialise `triples` against every row in `rows`, producing ground
/// `(subject, predicate, object)` `GraphElement` triples. Rows that leave a
/// template variable unbound are skipped for that triple pattern.
fn materialise_template(
    triples: &[TriplePattern],
    rows: &[SolutionRow],
) -> Vec<(GraphElement, GraphElement, GraphElement)> {
    let mut out = Vec::new();
    for row in rows {
        for pattern in triples {
            let s = resolve_term(&pattern.subject, row);
            let p = resolve_term(&pattern.predicate, row);
            let o = resolve_term(&pattern.object, row);
            if let (Some(s), Some(p), Some(o)) = (s, p, o) {
                out.push((s, p, o));
            }
        }
    }
    out
}

fn ground_quad(
    store: &mut Datastore,
    s: GraphElement,
    p: GraphElement,
    o: GraphElement,
) -> ingress::Quad {
    ingress::Quad {
        triple_id: DEFAULT_GRAPH_ELEMENT_ID,
        subject: store.add_resource(s),
        predicate: store.add_resource(p),
        obj: store.add_resource(o),
    }
}

// ── LOAD helpers ─────────────────────────────────────────────────────────────

/// Run `f` on the current thread in a way that is safe whether or not we are
/// inside a Tokio async context.
///
/// - Inside a **multi-thread** Tokio runtime: uses `tokio::task::block_in_place`
///   so the thread is removed from the async scheduler before the blocking call.
/// - Outside any Tokio runtime (e.g. synchronous unit tests): calls `f` directly.
///
/// Note: calling this from inside a **current-thread** (`LocalSet`) runtime is
/// not supported and will panic in `block_in_place`.  Tests that exercise
/// `NetworkPolicy::Allow` through the full HTTP stack must use
/// `#[tokio::test(flavor = "multi_thread")]`.
fn maybe_block_in_place<F, T>(f: F) -> T
where
    F: FnOnce() -> T,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

/// Maximum response body size for `LOAD` requests (64 MiB).
///
/// Also reused by `service_federation`'s `SERVICE` fetcher (issue #744) —
/// the same cap applies to a federated endpoint's response body.
///
/// Prevents memory exhaustion from oversized or streaming responses.
/// Related: <https://github.com/daghovland/rdf-datalog/issues/135>
pub(crate) const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Fetch an RDF document at `url` using a blocking HTTP client.
///
/// Returns `(body_bytes, content_type)` on success or an error string on failure.
///
/// # SSRF Hardening
///
/// This function applies four layers of SSRF protection (issues #135, #365):
///
/// 1. **`ssrf_preflight`**: Resolves the hostname and rejects requests that
///    would reach private/link-local/reserved IP ranges or use a non-HTTP scheme.
/// 2. **DNS-rebinding pinning**: The addresses validated by `ssrf_preflight` are
///    pinned into the HTTP client via `resolve_to_addrs`, so the actual connection
///    reuses that single resolution instead of letting `reqwest` re-resolve the
///    hostname independently at connect time. Without this, an attacker
///    controlling DNS for the target hostname could return a safe address to the
///    preflight and a private one to the real connect (TOCTOU).
/// 3. **Cross-host redirect blocking**: The HTTP client refuses to follow
///    redirects that change the target host (e.g. open redirects to internal
///    services).
/// 4. **64 MiB response cap**: Aborts reading after `MAX_BODY_BYTES` to prevent
///    memory exhaustion from streaming or oversized responses.
///
/// `allow_loopback` must only be `true` from test code — see
/// [`is_blocked_ip`]'s doc comment. Production callers always pass `false`.
///
/// Only call this function when `NetworkPolicy::Allow` or
/// `NetworkPolicy::AllowList` is active — and only enable those policies in
/// environments where all SPARQL clients are trusted.
fn fetch_rdf(
    url: &str,
    policy: &NetworkPolicy,
    allow_loopback: bool,
) -> Result<(Vec<u8>, String), String> {
    fetch_rdf_with_resolver(url, policy, allow_loopback, ssrf_preflight)
}

/// Same as [`fetch_rdf`], but with the preflight resolution step factored out
/// so tests can inject a stub and assert it is invoked exactly once — the
/// property that closes the DNS-rebinding TOCTOU window (see [`fetch_rdf`]'s
/// doc comment). Production code always goes through [`fetch_rdf`], which
/// wires in the real `ssrf_preflight`.
fn fetch_rdf_with_resolver<F>(
    url: &str,
    policy: &NetworkPolicy,
    allow_loopback: bool,
    resolve: F,
) -> Result<(Vec<u8>, String), String>
where
    F: FnOnce(&str, bool) -> Result<Vec<std::net::SocketAddr>, String>,
{
    let client = build_hardened_client(url, policy, allow_loopback, resolve, "LOAD")?;

    let resp = client
        .get(url)
        .header(
            reqwest::header::ACCEPT,
            "text/turtle, application/n-triples;q=0.9, \
             application/ld+json;q=0.8, application/trig;q=0.7, */*;q=0.5",
        )
        .send()
        .map_err(|e| format!("HTTP request failed for <{url}>: {e}"))?;

    read_capped_response(resp, url, "LOAD")
}

/// Build an SSRF-hardened blocking `reqwest` client for a GET/POST request
/// to `url`: applies the `AllowList` prefix check, the `resolve`-provided
/// preflight (host/IP validation), DNS-rebinding pinning (the client's
/// connection is pinned to exactly the addresses `resolve` validated, never
/// re-resolving the hostname independently), and cross-host redirect
/// blocking.
///
/// Shared by [`fetch_rdf_with_resolver`] (`LOAD <url>`, a `GET`) and
/// `service_federation`'s SERVICE fetcher (a `POST`, issue #744) — one SSRF
/// code path, not two independently-maintained copies. `label` is used only
/// to prefix error messages (`"LOAD"` vs. `"SERVICE"`) so a SERVICE fetch
/// failure doesn't confusingly claim to be a LOAD failure.
pub(crate) fn build_hardened_client<F>(
    url: &str,
    policy: &NetworkPolicy,
    allow_loopback: bool,
    resolve: F,
    label: &str,
) -> Result<reqwest::blocking::Client, String>
where
    F: FnOnce(&str, bool) -> Result<Vec<std::net::SocketAddr>, String>,
{
    // 0. AllowList prefix check: reject URLs not matching any configured prefix.
    //    This runs before the SSRF preflight so the error is unambiguous.
    if let NetworkPolicy::AllowList(prefixes) = policy
        && !prefixes.iter().any(|p| url.starts_with(p.as_str()))
    {
        return Err(format!(
            "{label} <{url}>: URL is not in the configured allow-list"
        ));
    }

    // 1. SSRF preflight: block private/reserved IPs and unsupported schemes.
    //    The returned addresses are the *only* ones the actual connection is
    //    permitted to use (see step 2 below) — this is the single DNS
    //    resolution for this request.
    let validated_addrs = resolve(url, allow_loopback)?;

    let parsed = url::Url::parse(url).map_err(|e| format!("invalid URL <{url}>: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("{label} <{url}>: missing host"))?;

    // 2. Build client with cross-host redirect blocking, pinning the target
    //    host to the addresses validated in step 1 so the actual connection
    //    cannot be redirected to a different IP via a second DNS lookup.
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .resolve_to_addrs(host, &validated_addrs)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let same_host = attempt
                .previous()
                .last()
                .and_then(|u| u.host_str())
                .zip(attempt.url().host_str())
                .is_some_and(|(prev, next)| prev == next);
            if !same_host {
                attempt.error("cross-host redirect blocked for SSRF safety")
            } else if attempt.previous().len() >= 5 {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))
}

/// Read a response body with the shared `MAX_BODY_BYTES` cap, returning
/// `(body_bytes, content_type)` on success. Shared by [`fetch_rdf_with_resolver`]
/// and `service_federation`'s SERVICE fetcher.
pub(crate) fn read_capped_response(
    resp: reqwest::blocking::Response,
    url: &str,
    label: &str,
) -> Result<(Vec<u8>, String), String> {
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {status} when fetching <{url}>"));
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();

    // Response body cap: check Content-Length first for a fast path, then
    // enforce cap while streaming.
    if let Some(len) = resp.content_length()
        && len > MAX_BODY_BYTES as u64
    {
        return Err(format!(
            "{label} <{url}>: response too large ({len} bytes; limit is {MAX_BODY_BYTES})"
        ));
    }
    use std::io::Read;
    let mut buf = Vec::new();
    resp.take((MAX_BODY_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read response body from <{url}>: {e}"))?;
    if buf.len() > MAX_BODY_BYTES {
        return Err(format!(
            "{label} <{url}>: response too large (limit is 64 MiB)"
        ));
    }

    Ok((buf, content_type))
}

/// Parse `bytes` as RDF, intern the resulting terms into `store`, and return
/// the resulting quads (ids valid in `store`) -- without writing them into
/// `store.named_graphs`.
///
/// The format is inferred from `content_type`.  Triples go into `into_graph`
/// (a named graph IRI) or the default graph when `into_graph` is `None`.
/// `source_url` is used as the Turtle base IRI for resolving relative IRIs.
///
/// Callers must apply the returned quads to `store` themselves (buffering
/// them through `pending_inserts` in [`apply_prepared_update_with_options`],
/// so they flow through the same end-of-request `apply_reasoner_delta` call
/// as every other insert-producing update op -- see #775). Writing directly
/// to `store` from here, as this function used to do, would bypass an active
/// `IncrementalReasoner` entirely.
fn load_fetched(
    store: &mut Datastore,
    bytes: &[u8],
    content_type: &str,
    into_graph: Option<&str>,
    source_url: &str,
) -> Result<Vec<ingress::Quad>, String> {
    // Strip content-type parameters (e.g. `text/turtle; charset=utf-8`).
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let mut tmp = Datastore::new(64);
    match ct.as_str() {
        "text/turtle"
        | "text/n3"
        | "application/n-triples"
        | "application/x-turtle"
        | "application/trig" => {
            turtle::parse_turtle_with_base(&mut tmp, bytes, source_url)
                .map_err(|e| format!("Turtle parse error in <{source_url}>: {e}"))?;
        }
        "application/ld+json" => {
            // Use Deny for nested network requests to prevent SSRF chaining.
            jsonld_parser::parse_jsonld(&mut tmp, bytes, NetworkPolicy::Deny)
                .map_err(|e| format!("JSON-LD parse error in <{source_url}>: {e:?}"))?;
        }
        "application/rdf+xml" => {
            return Err(format!(
                "LOAD <{source_url}>: RDF/XML is not yet supported as a remote format"
            ));
        }
        _ => {
            // Unknown content type: attempt Turtle as the most common RDF format.
            turtle::parse_turtle_with_base(&mut tmp, bytes, source_url).map_err(|e| {
                format!("failed to parse <{source_url}> as Turtle (content-type: {ct}): {e}")
            })?;
        }
    }

    // Determine the target graph ID in the main store.
    let target_graph_id = match into_graph {
        None => DEFAULT_GRAPH_ELEMENT_ID,
        Some(iri) => {
            let elem = GraphElement::NodeOrEdge(RdfResource::Iri(IriReference(iri.to_string())));
            store.resources.add_resource(elem)
        }
    };

    // Copy all triples from the temp store's default graph into the target graph.
    let quads: Vec<ingress::Quad> = tmp
        .named_graphs
        .get_graph(DEFAULT_GRAPH_ELEMENT_ID)
        .map(|q| {
            let s = store
                .resources
                .add_resource(tmp.resources.get_graph_element(q.subject).clone());
            let p = store
                .resources
                .add_resource(tmp.resources.get_graph_element(q.predicate).clone());
            let o = store
                .resources
                .add_resource(tmp.resources.get_graph_element(q.obj).clone());
            ingress::Quad {
                triple_id: target_graph_id,
                subject: s,
                predicate: p,
                obj: o,
            }
        })
        .collect();
    Ok(quads)
}

/// Convenience wrapper: parse, discard log entries, apply.
/// Use only when persistence is not configured and no incremental reasoner is active.
pub fn execute_update(store: &mut Datastore, ops: Vec<UpdateOp>) -> Result<(), String> {
    let (prepared, _) = prepare_update("ds", store, ops)?;
    apply_prepared_update(store, prepared, None, NetworkPolicy::Deny)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn ensure_trailing_dot(content: &str) -> String {
    let t = content.trim_end();
    // A `GRAPH <iri> { ... }` block (TriG `wrappedGraph` production) is
    // already a complete top-level statement on its own — unlike a bare
    // `TriplesTemplate`, it does not take a terminating `.`, and appending
    // one after the closing `}` would itself be a stray, invalid top-level
    // statement. Only synthesize a `.` for content that looks like it ends
    // mid-triple.
    if t.ends_with('.') || t.ends_with('}') {
        content.to_string()
    } else {
        format!("{t} .")
    }
}

/// Parse `content` (the body of an `INSERT DATA`/`DELETE DATA` block) as
/// TriG, seeded with `prefixes` captured from the update request's own
/// `PREFIX` prologue.
///
/// The SPARQL 1.1 `QuadData` grammar production used by `INSERT
/// DATA`/`DELETE DATA` allows `GRAPH <iri> { ... }` blocks alongside bare
/// triples — it is TriG-shaped, not plain-Turtle-shaped. We use
/// `turtle::parse_trig` (a syntactic superset of Turtle: a body with no
/// `GRAPH` blocks parses identically either way) so that named-graph data
/// is accepted instead of rejected with a parse error. See
/// [#404](https://github.com/daghovland/rdf-datalog/issues/404).
///
/// `turtle::parse_trig` only understands Turtle/TriG's own
/// `@prefix p: <iri> .` directive syntax (trailing dot), not SPARQL's
/// `PREFIX p: <iri>` (no dot), and has no API to pre-seed a prefix map — so
/// each declared prefix is synthesized as an `@prefix` line and prepended
/// to the content before parsing. See
/// [#392](https://github.com/daghovland/rdf-datalog/issues/392).
fn parse_turtle_content(
    content: &str,
    prefixes: &HashMap<String, String>,
) -> Result<Datastore, String> {
    let mut tmp = Datastore::new(64);
    let mut body = String::new();
    for (name, iri) in prefixes {
        use std::fmt::Write as _;
        let _ = writeln!(body, "@prefix {name}: <{iri}> .");
    }
    body.push_str(&ensure_trailing_dot(content));
    turtle::parse_trig(&mut tmp, body.as_bytes())
        .map(|_| tmp)
        .map_err(|e| format!("parse error: {e}"))
}

// ── SSRF helpers ─────────────────────────────────────────────────────────────

/// Returns `true` if `ip` should be blocked to prevent SSRF attacks.
///
/// Blocked ranges:
/// - RFC 1918 private addresses (`Ipv4Addr::is_private`): 10/8, 172.16/12, 192.168/16
/// - Link-local / cloud metadata (`Ipv4Addr::is_link_local`): 169.254/16
/// - Unspecified (`Ipv4Addr::is_unspecified`): 0.0.0.0
/// - IPv6 loopback (`Ipv6Addr::is_loopback`): ::1
/// - IPv6 unique-local (`Ipv6Addr::is_unique_local`): fc00::/7
/// - IPv6 link-local (`Ipv6Addr::is_unicast_link_local`): fe80::/10
/// - IPv6 unspecified (`Ipv6Addr::is_unspecified`): ::
/// - IPv4-mapped/-compatible IPv6 addresses (`::ffff:a.b.c.d`, `::a.b.c.d`):
///   unwrapped via `Ipv6Addr::to_ipv4` and re-checked against the IPv4 rules
///   above, so e.g. `::ffff:169.254.169.254` is blocked exactly like
///   `169.254.169.254` would be.
///
/// `allow_loopback` controls whether IPv4 loopback (127.0.0.0/8) and IPv6
/// loopback (`::1`) are exempted from blocking.
///
/// # Security
///
/// `allow_loopback` must only ever be `true` in test code. It exists solely
/// so wiremock-based integration tests (which bind mock HTTP servers to
/// `127.0.0.1`) can exercise `NetworkPolicy::Allow`/`AllowList` without also
/// standing up a real (non-loopback) listener. Production deployments must
/// always pass `false` here — loopback-bound services (e.g. a database admin
/// UI, a cloud-metadata proxy sidecar) are exactly the kind of target SSRF
/// protection exists to block.
/// See: <https://github.com/daghovland/rdf-datalog/issues/365>,
/// <https://github.com/daghovland/rdf-datalog/issues/135>
fn is_blocked_ip(ip: std::net::IpAddr, allow_loopback: bool) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || (!allow_loopback && v4.is_loopback())
        }
        IpAddr::V6(v6) => {
            (!allow_loopback && v6.is_loopback())
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_unspecified()
                || v6
                    .to_ipv4()
                    .is_some_and(|v4| is_blocked_ip(IpAddr::V4(v4), allow_loopback))
        }
    }
}

/// Validate `url` against SSRF-dangerous targets before making any network request.
///
/// Checks performed:
/// 1. URL must parse successfully.
/// 2. Scheme must be `http` or `https`.
/// 3. Hostname must resolve to at least one IP address, none of which may be
///    in a blocked range (see [`is_blocked_ip`]).
///
/// Returns the resolved, validated addresses on success (the caller pins the
/// actual connection to exactly these addresses, closing the DNS-rebinding
/// TOCTOU window between this check and the real request — see [`fetch_rdf`]),
/// or an error string describing the rejection reason.
///
/// Uses [`url::Url::socket_addrs`] rather than manually formatting
/// `"{host}:{port}"` and calling `to_socket_addrs`: `Url::host_str` already
/// includes the brackets for an IPv6 literal host (e.g. `"[fd00::1]"`), so the
/// manual form happens to produce a parseable `SocketAddr` string too — but
/// `socket_addrs` is the API designed for this and avoids relying on that
/// implementation detail of `host_str`'s output format.
pub(crate) fn ssrf_preflight(
    url: &str,
    allow_loopback: bool,
) -> Result<Vec<std::net::SocketAddr>, String> {
    let parsed = url::Url::parse(url).map_err(|e| format!("invalid URL <{url}>: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(format!(
                "LOAD <{url}>: only http/https allowed, got {scheme}"
            ));
        }
    }
    let addrs = parsed
        .socket_addrs(|| None)
        .map_err(|e| format!("LOAD <{url}>: DNS resolution failed: {e}"))?;
    for addr in &addrs {
        if is_blocked_ip(addr.ip(), allow_loopback) {
            return Err(format!(
                "LOAD <{url}>: blocked — resolves to private/reserved IP {}",
                addr.ip()
            ));
        }
    }
    Ok(addrs)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── SSRF unit tests ───────────────────────────────────────────────────────

    #[test]
    fn test_is_blocked_private_10() {
        use std::net::IpAddr;
        let ip: IpAddr = "10.0.0.1".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "10.0.0.1 must be blocked (RFC 1918)"
        );
    }

    #[test]
    fn test_is_blocked_private_172() {
        use std::net::IpAddr;
        let ip: IpAddr = "172.16.0.1".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "172.16.0.1 must be blocked (RFC 1918)"
        );
    }

    #[test]
    fn test_is_blocked_private_192168() {
        use std::net::IpAddr;
        let ip: IpAddr = "192.168.1.1".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "192.168.1.1 must be blocked (RFC 1918)"
        );
    }

    #[test]
    fn test_is_blocked_link_local() {
        use std::net::IpAddr;
        let ip: IpAddr = "169.254.169.254".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "169.254.169.254 must be blocked (link-local / AWS metadata)"
        );
    }

    #[test]
    fn test_is_blocked_ipv6_loopback() {
        use std::net::IpAddr;
        let ip: IpAddr = "::1".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "::1 must be blocked (IPv6 loopback) when allow_loopback is false"
        );
    }

    #[test]
    fn test_is_not_blocked_public_ip() {
        use std::net::IpAddr;
        let ip: IpAddr = "93.184.216.34".parse().unwrap();
        assert!(
            !is_blocked_ip(ip, false),
            "93.184.216.34 (example.com) must NOT be blocked"
        );
    }

    /// Issue #365 gap 1: IPv4 loopback was unconditionally NOT blocked, even
    /// in production (`allow_loopback = false`). It must now be blocked by
    /// default, just like every other loopback/private range.
    #[test]
    fn test_is_blocked_loopback_v4_by_default() {
        use std::net::IpAddr;
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "127.0.0.1 must be blocked by default (issue #365)"
        );
    }

    /// The test-only escape hatch: `allow_loopback = true` still exempts IPv4
    /// loopback, so wiremock-based tests keep working.
    #[test]
    fn test_is_not_blocked_loopback_v4_when_allowed() {
        use std::net::IpAddr;
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(
            !is_blocked_ip(ip, true),
            "127.0.0.1 must NOT be blocked when allow_loopback=true (test escape hatch)"
        );
    }

    /// The test-only escape hatch also exempts IPv6 loopback (`::1`).
    #[test]
    fn test_is_not_blocked_ipv6_loopback_when_allowed() {
        use std::net::IpAddr;
        let ip: IpAddr = "::1".parse().unwrap();
        assert!(
            !is_blocked_ip(ip, true),
            "::1 must NOT be blocked when allow_loopback=true (test escape hatch)"
        );
    }

    /// Issue #365 gap 2: IPv6 unique-local addresses (fc00::/7, the IPv6
    /// analogue of RFC 1918) were not blocked at all.
    #[test]
    fn test_is_blocked_ipv6_unique_local() {
        use std::net::IpAddr;
        let ip: IpAddr = "fc00::1".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "fc00::1 must be blocked (IPv6 unique-local, RFC 4193)"
        );
    }

    /// Issue #365 gap 2: IPv6 link-local addresses (fe80::/10) were not
    /// blocked at all.
    #[test]
    fn test_is_blocked_ipv6_link_local() {
        use std::net::IpAddr;
        let ip: IpAddr = "fe80::1".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "fe80::1 must be blocked (IPv6 link-local)"
        );
    }

    /// Issue #365 gap 2: an IPv4-mapped IPv6 address pointing at the AWS/GCP
    /// cloud-metadata range must be blocked exactly like the plain IPv4 form.
    #[test]
    fn test_is_blocked_ipv6_mapped_metadata() {
        use std::net::IpAddr;
        let ip: IpAddr = "::ffff:169.254.169.254".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "::ffff:169.254.169.254 must be blocked (IPv4-mapped cloud metadata)"
        );
    }

    /// An IPv4-mapped loopback address must respect `allow_loopback` exactly
    /// like the plain IPv4 form does — this exercises the unmap-then-recurse
    /// path in `is_blocked_ip` rather than just the native IPv6 checks.
    #[test]
    fn test_is_blocked_ipv6_mapped_loopback_respects_allow_loopback() {
        use std::net::IpAddr;
        let ip: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        assert!(
            is_blocked_ip(ip, false),
            "::ffff:127.0.0.1 must be blocked by default"
        );
        assert!(
            !is_blocked_ip(ip, true),
            "::ffff:127.0.0.1 must NOT be blocked when allow_loopback=true"
        );
    }

    // ── ssrf_preflight unit tests ─────────────────────────────────────────────

    #[test]
    fn test_ssrf_preflight_blocks_unsupported_scheme() {
        let result = ssrf_preflight("ftp://example.org/data.ttl", false);
        assert!(result.is_err(), "ftp:// must be rejected");
        let msg = result.unwrap_err();
        assert!(
            msg.contains("only http/https allowed"),
            "error message must mention scheme: {msg}"
        );
    }

    #[test]
    fn test_ssrf_preflight_blocks_private_ip() {
        let result = ssrf_preflight("http://10.0.0.1/data.ttl", false);
        assert!(result.is_err(), "10.0.0.1 must be rejected by preflight");
    }

    #[test]
    fn test_ssrf_preflight_blocks_link_local_ip() {
        let result = ssrf_preflight("http://169.254.169.254/", false);
        assert!(
            result.is_err(),
            "169.254.169.254 must be rejected by preflight"
        );
    }

    /// Issue #365 gap 1, at the URL/preflight level (not just `is_blocked_ip`):
    /// loopback must be blocked by default.
    #[test]
    fn test_ssrf_preflight_blocks_loopback_v4_by_default() {
        let result = ssrf_preflight("http://127.0.0.1/data.ttl", false);
        assert!(
            result.is_err(),
            "127.0.0.1 must be rejected by preflight by default"
        );
    }

    /// Issue #365 gap 2, exercised via the URL-level `ssrf_preflight` API
    /// (not just `is_blocked_ip` directly): a bracketed IPv6 literal host
    /// must resolve and be validated against the expanded IPv6 blocklist,
    /// confirming the `Url::socket_addrs`-based resolution path (which
    /// `ssrf_preflight` now uses) carries IPv6 literal addresses through to
    /// `is_blocked_ip` correctly.
    #[test]
    fn test_ssrf_preflight_handles_ipv6_literal_url() {
        let result = ssrf_preflight("http://[fc00::1]/data.ttl", false);
        let err = result.expect_err("fc00::1 must be rejected by preflight");
        assert!(
            err.contains("blocked"),
            "must be rejected as blocked (SSRF), not a DNS-resolution error: {err}"
        );
    }

    /// Issue #365 gap 3 (DNS-rebinding TOCTOU): closes the window between
    /// `ssrf_preflight`'s resolution and the actual connection by pinning the
    /// connection to the addresses `ssrf_preflight` already validated
    /// (`resolve_to_addrs`), instead of letting `reqwest` re-resolve the
    /// hostname independently at connect time.
    ///
    /// This is proven *structurally*, not by observing a call count: the URL
    /// uses a hostname in the `.invalid` TLD (RFC 2606 — guaranteed to never
    /// resolve via real DNS). A resolver seam is injected in place of the
    /// real `ssrf_preflight` so the "preflight" step can hand back the test
    /// listener's real loopback address without touching real DNS at all. If
    /// `fetch_rdf`'s connection step performed its own, independent
    /// resolution of `no-such-host.invalid` (the pre-fix behavior), that
    /// resolution would fail — `.invalid` never resolves — and the fetch
    /// would error out. Instead, the fetch must succeed, which is only
    /// possible if the connection reused the address pinned from the single
    /// preflight resolution, exactly like a real rebinding attacker's second,
    /// independently-resolved (and differently-answered) DNS lookup would be
    /// bypassed.
    #[test]
    fn test_fetch_rdf_pins_resolved_address_closes_toctou() {
        // A raw TCP listener standing in for "the real service" that the
        // pinned address must reach — reachable only via the address handed
        // back by the injected resolver below, never via real DNS.
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("failed to bind test listener");
        let addr = listener.local_addr().expect("local_addr");
        let body = "hello";
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/turtle\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let server_thread = std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let resolve_call_count = std::cell::Cell::new(0usize);
        // `.invalid` (RFC 2606) is guaranteed to never resolve via real DNS,
        // so any *actual* resolution of this hostname is proof of a second,
        // independent lookup that the fix must not perform.
        let url = format!("http://no-such-host.invalid:{}/data.ttl", addr.port());
        let result = fetch_rdf_with_resolver(&url, &NetworkPolicy::Allow, true, |_u, _allow_lb| {
            resolve_call_count.set(resolve_call_count.get() + 1);
            // Stand in for a preflight resolution that validated this
            // hostname against `addr` — the real service's loopback address —
            // without going through real DNS.
            Ok(vec![addr])
        });

        server_thread.join().expect("test server thread panicked");

        let (bytes, _content_type) = result.expect(
            "fetch must succeed by reusing the pinned address; a real second DNS lookup of \
             a `.invalid` hostname would fail and this would error out instead",
        );
        assert_eq!(bytes, body.as_bytes(), "fetched body must match");
        assert_eq!(
            resolve_call_count.get(),
            1,
            "the resolver seam must be invoked exactly once per fetch"
        );
    }

    // ── existing parse tests ──────────────────────────────────────────────────

    #[test]
    fn parse_insert_data() {
        let ops =
            parse_update(r#"INSERT DATA { <http://example.org/s> <http://example.org/p> "o" . }"#)
                .unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(ops[0], UpdateOp::InsertData { .. }));
    }

    // ── #392: prologue PREFIX capture ─────────────────────────────────────────

    #[test]
    fn skip_prologue_captures_declared_prefix() {
        let (decls, rest) = skip_prologue("PREFIX ex: <http://example.com/ns/> INSERT DATA { }");
        assert_eq!(
            decls,
            vec![("ex".to_string(), "http://example.com/ns/".to_string())]
        );
        assert_eq!(rest, "INSERT DATA { }");
    }

    #[test]
    fn skip_prologue_captures_multiple_prefixes_and_base() {
        let (decls, rest) = skip_prologue(
            "BASE <http://example.com/> PREFIX a: <http://a.example/> PREFIX b: <http://b.example/> INSERT DATA { }",
        );
        assert_eq!(
            decls,
            vec![
                ("a".to_string(), "http://a.example/".to_string()),
                ("b".to_string(), "http://b.example/".to_string()),
            ]
        );
        assert_eq!(rest, "INSERT DATA { }");
    }

    #[test]
    fn parse_update_attaches_prefix_to_insert_data() {
        let ops = parse_update(
            r#"PREFIX ex: <http://example.com/ns/> INSERT DATA { <urn:x> a ex:Thing . }"#,
        )
        .unwrap();
        assert_eq!(ops.len(), 1);
        match &ops[0] {
            UpdateOp::InsertData { prefixes, .. } => {
                assert_eq!(
                    prefixes.get("ex").map(String::as_str),
                    Some("http://example.com/ns/")
                );
            }
            other => panic!("expected InsertData, got {other:?}"),
        }
    }

    #[test]
    fn parse_update_carries_prefix_forward_across_ops() {
        let ops = parse_update(
            r#"PREFIX ex: <http://example.com/ns/>
               INSERT DATA { <urn:a> a ex:Thing . } ;
               INSERT DATA { <urn:b> a ex:Thing . }"#,
        )
        .unwrap();
        assert_eq!(ops.len(), 2);
        for op in &ops {
            match op {
                UpdateOp::InsertData { prefixes, .. } => {
                    assert_eq!(
                        prefixes.get("ex").map(String::as_str),
                        Some("http://example.com/ns/"),
                        "ex: prefix from the first op's prologue must carry forward"
                    );
                }
                other => panic!("expected InsertData, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_clear_default() {
        let ops = parse_update("CLEAR DEFAULT").unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(ops[0], UpdateOp::ClearDefault));
    }

    #[test]
    fn parse_drop_graph() {
        let ops = parse_update("DROP GRAPH <http://example.org/g>").unwrap();
        assert_eq!(ops.len(), 1);
        assert!(matches!(ops[0], UpdateOp::DropGraph(_)));
    }

    #[test]
    fn parse_multi_op() {
        let ops = parse_update(r#"INSERT DATA { <s> <p> <o> . } ; CLEAR DEFAULT"#).unwrap();
        assert_eq!(ops.len(), 2);
    }

    #[test]
    fn parse_malformed_returns_err() {
        assert!(parse_update("MANGLE DATA { }").is_err());
    }

    /// Regression: log entries and applied quads must describe the same triples.
    ///
    /// Previously `ops_to_log_entries` and `execute_update` each parsed the same
    /// Turtle content independently. `prepare_update` now parses once and derives
    /// both the WAL entries and the in-memory apply from the single result.
    #[test]
    fn insert_log_entries_match_applied_quads() {
        let content = r#"<http://example.org/s> <http://example.org/p> <http://example.org/o> ."#;
        let ops = parse_update(&format!("INSERT DATA {{ {content} }}")).unwrap();

        let mut store = Datastore::new(64);
        let (prepared, log_entries) = prepare_update("ds", &store, ops).unwrap();

        assert_eq!(log_entries.len(), 1, "one triple → one log entry");

        apply_prepared_update(&mut store, prepared, None, NetworkPolicy::Deny).unwrap();

        // The single quad in the store must match the single log entry.
        let quads: Vec<_> = store
            .named_graphs
            .get_graph(DEFAULT_GRAPH_ELEMENT_ID)
            .collect();
        assert_eq!(quads.len(), 1, "one quad in store");

        if let LogEntry::InsertQuad { s, p, o, .. } = &log_entries[0] {
            let q = &quads[0];
            let actual_s = to_repr(store.resources.get_graph_element(q.subject));
            let actual_p = to_repr(store.resources.get_graph_element(q.predicate));
            let actual_o = to_repr(store.resources.get_graph_element(q.obj));
            assert_eq!(s, &actual_s, "subject must match");
            assert_eq!(p, &actual_p, "predicate must match");
            assert_eq!(o, &actual_o, "object must match");
        } else {
            panic!("expected InsertQuad log entry, got {:?}", log_entries[0]);
        }
    }

    // ── AllowList unit tests (issue #136) ────────────────────────────────────

    /// `fetch_rdf` with `AllowList` rejects URLs that do not start with any prefix.
    #[test]
    fn test_allowlist_prefix_no_match() {
        let policy = NetworkPolicy::AllowList(vec![
            "https://example.org/".to_string(),
            "https://data.gov/".to_string(),
        ]);
        let err = fetch_rdf("https://evil.example.com/data.ttl", &policy, false)
            .expect_err("should be rejected by allowlist");
        assert!(
            err.contains("not in the configured allow-list"),
            "unexpected error: {err}"
        );
    }

    /// `fetch_rdf` with `AllowList` proceeds past the prefix check for matching URLs
    /// (i.e. the allowlist gate does not fire; failure is from a later layer, not
    /// the gate — since `allow_loopback` is `false` here, that later layer is now
    /// the SSRF preflight's loopback block rather than the network itself).
    #[test]
    fn test_allowlist_prefix_match_reaches_network() {
        // Use an obviously unreachable URL so the test stays offline, but the
        // prefix does match — we want to confirm the AllowList check passes and
        // the error comes from a later layer (ssrf_preflight or HTTP), not from
        // the allowlist logic.
        let policy = NetworkPolicy::AllowList(vec!["http://127.0.0.1".to_string()]);
        let result = fetch_rdf("http://127.0.0.1:1/data.ttl", &policy, false);
        // The AllowList gate must NOT produce an "allow-list" error.
        if let Err(ref e) = result {
            assert!(
                !e.contains("not in the configured allow-list"),
                "AllowList should not fire for matching URL; got: {e}"
            );
        }
        // (The call may succeed or fail depending on whether port 1 is reachable
        // or loopback is blocked; what matters is that the allowlist gate did
        // not block it.)
    }

    /// Unit test for `parse_network_policy` CLI parsing of `allow:<prefixes>`.
    ///
    /// This lives here rather than in `src/main.rs` to avoid a circular dependency.
    /// The equivalent main.rs test is in `tests/allowlist.rs`.
    #[test]
    fn test_allowlist_deny_policy_rejects_all() {
        let policy = NetworkPolicy::Deny;
        let ops = parse_update("LOAD <http://example.org/data.ttl>").unwrap();
        let mut store = Datastore::new(64);
        let (prepared, _) = prepare_update("ds", &store, ops).unwrap();
        let result = apply_prepared_update(&mut store, prepared, None, policy);
        assert!(result.is_err(), "Deny policy must return error");
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("remote network access is disabled"),
            "unexpected message: {msg}"
        );
    }

    #[test]
    fn delete_log_entries_match_removed_quads() {
        let content = r#"<http://example.org/s> <http://example.org/p> <http://example.org/o> ."#;

        // Seed the store with the triple.
        let mut store = Datastore::new(64);
        let insert_ops = parse_update(&format!("INSERT DATA {{ {content} }}")).unwrap();
        let (prepared, _) = prepare_update("ds", &store, insert_ops).unwrap();
        apply_prepared_update(&mut store, prepared, None, NetworkPolicy::Deny).unwrap();
        assert_eq!(
            store
                .named_graphs
                .get_graph(DEFAULT_GRAPH_ELEMENT_ID)
                .count(),
            1
        );

        // Now delete it.
        let delete_ops = parse_update(&format!("DELETE DATA {{ {content} }}")).unwrap();
        let (prepared, log_entries) = prepare_update("ds", &store, delete_ops).unwrap();
        assert_eq!(log_entries.len(), 1, "one log entry for the deletion");
        assert!(
            matches!(log_entries[0], LogEntry::DeleteQuad { .. }),
            "log entry should be DeleteQuad"
        );

        apply_prepared_update(&mut store, prepared, None, NetworkPolicy::Deny).unwrap();
        assert_eq!(
            store
                .named_graphs
                .get_graph(DEFAULT_GRAPH_ELEMENT_ID)
                .count(),
            0,
            "store should be empty after delete"
        );
    }
}
