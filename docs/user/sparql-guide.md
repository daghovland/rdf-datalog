# SPARQL guide

SPARQL is the standard query language for RDF. If you know SQL, many concepts will
feel familiar — but instead of rows and columns, you match graph patterns.

All examples below assume the `people.ttl` from the [quickstart](quickstart.md) is loaded.

---

## Basic pattern matching

A SPARQL query has a `SELECT` clause (what to return) and a `WHERE` clause (what to match).

Variables start with `?`. A triple pattern in the WHERE clause matches any triple where
the fixed parts match and the variables bind to whatever is there.

```sparql
PREFIX ex: <http://example.org/>
SELECT ?person WHERE {
    ?person a ex:Person .
}
```

`a` is shorthand for `rdf:type`. This finds every subject that has been declared a `Person`.

---

## Filtering results

Use `FILTER` with any comparison expression:

```sparql
PREFIX ex: <http://example.org/>
SELECT ?person ?age WHERE {
    ?person a ex:Person ;
            ex:age ?age .
    FILTER (?age >= 18)
}
```

Available operators: `=`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`

Useful functions: `regex(?var, "pattern")`, `strlen(?var)`, `lang(?var)`,
`datatype(?var)`, `isIRI(?var)`, `isLiteral(?var)`, `str(?var)`

---

## Optional data

`OPTIONAL` lets you include data that may or may not exist, without excluding rows where
it is missing (like a LEFT JOIN in SQL):

```sparql
PREFIX ex:   <http://example.org/>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
SELECT ?person ?label WHERE {
    ?person a ex:Person .
    OPTIONAL { ?person rdfs:label ?label }
}
```

Rows where the person has no `rdfs:label` will have `?label` unbound (empty).

---

## Multiple patterns on the same subject

Turtle shorthand (`;` and `,`) works in SPARQL too:

```sparql
PREFIX ex: <http://example.org/>
SELECT ?person ?age WHERE {
    ?person a ex:Person ;
            ex:age ?age .
}
```

This is equivalent to writing two separate triple patterns for `?person`.

---

## Following relationships

Join on a shared variable to follow relationships across triples:

```sparql
PREFIX ex:   <http://example.org/>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
SELECT ?person ?contact ?contactName WHERE {
    ?person a ex:Person .
    ?person ex:knows ?contact .
    ?contact rdfs:label ?contactName .
}
```

---

## UNION — alternative patterns

Use `UNION` when you want results matching either of two patterns:

```sparql
PREFIX ex: <http://example.org/>
SELECT ?x WHERE {
    { ?x a ex:Person . }
    UNION
    { ?x a ex:Organisation . }
}
```

---

## Named graphs

Data can be stored in named graphs. Use `GRAPH` to query a specific graph:

```sparql
SELECT ?s ?p ?o WHERE {
    GRAPH <http://example.org/myDataset> {
        ?s ?p ?o .
    }
}
```

Omit the `GRAPH` clause to query the default graph only.

### Union default graph

Sometimes it's more convenient to query across every named graph without
having to name them, or wrap every pattern in `GRAPH ?g`. Add
`FROM <urn:x-arq:UnionGraph>` to a query to make its *default* graph the
union of every named graph (the real default graph's own triples are
included too):

```sparql
SELECT ?s ?p ?o
FROM <urn:x-arq:UnionGraph>
WHERE {
    ?s ?p ?o .
}
```

This pseudo-graph IRI is Apache Jena/ARQ's own convention for the same
feature (`ja:unionDefaultGraph true` is Fuseki's equivalent *dataset-level*
setting) — reused here verbatim rather than inventing a new one, so it's
immediately recognizable to anyone coming from Jena/Fuseki. Unlike Fuseki's
setting, this is a **per-query** opt-in, not a per-dataset one: a query with
no `FROM <urn:x-arq:UnionGraph>` clause sees only the ordinary default
graph, exactly as before. `GRAPH ?g` keeps working unchanged alongside it.
See issue [#834](https://github.com/daghovland/rdf-datalog/issues/834) for
the per-query vs. per-dataset design rationale.

---

## DISTINCT and LIMIT

Remove duplicates with `DISTINCT`. Cap result count with `LIMIT`:

```sparql
PREFIX ex: <http://example.org/>
SELECT DISTINCT ?class WHERE {
    ?x a ?class .
}
LIMIT 20
```

`OFFSET` skips the first N results — useful for pagination:

```sparql
SELECT ?s WHERE { ?s ?p ?o } LIMIT 10 OFFSET 20
```

---

## Inline data with VALUES

`VALUES` lets you supply a fixed set of values to match against:

```sparql
PREFIX ex: <http://example.org/>
SELECT ?person ?age WHERE {
    VALUES ?person { ex:Alice ex:Bob }
    ?person ex:age ?age .
}
```

---

## SELECT *

`SELECT *` returns all variables bound in the WHERE clause:

```sparql
SELECT * WHERE { ?s ?p ?o } LIMIT 5
```

---

## Supported features at a glance

| Feature | Supported |
|---|---|
| `SELECT`, `SELECT DISTINCT`, `SELECT *` | ✓ |
| Basic graph patterns, `;` and `,` shorthand | ✓ |
| `FILTER` — comparisons, `regex()`, `lang()`, `bound()`, `EXISTS`, `NOT EXISTS` | ✓ |
| `OPTIONAL` | ✓ |
| `UNION`, `MINUS` | ✓ |
| `GRAPH` — named-graph patterns | ✓ |
| `BIND`, subqueries | ✓ |
| `VALUES` — inline data | ✓ |
| `LIMIT`, `OFFSET` | ✓ |
| Property paths — `/`, `*`, `+`, `?`, `\|`, `^`, `!` (all forms) | ✓ |
| `GROUP BY`, `HAVING`, `ORDER BY` | ✓ |
| Aggregates (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `SAMPLE`, `GROUP_CONCAT`) | ✓ |
| `CONSTRUCT`, `ASK`, `DESCRIBE` | ✓ |
| `FROM` / `FROM NAMED` dataset clauses | ✓ |
| `FROM <urn:x-arq:UnionGraph>` — opt-in per-query union default graph | ✓ |
| SPARQL Update (`INSERT/DELETE WHERE`, `INSERT/DELETE DATA`, `CLEAR`, `DROP`, …) | ✓ |
| Scalar builtins (`COALESCE`, `IF`, `CONCAT`, `UCASE`, `LCASE`, `SUBSTR`, date/time, hash…) | ✓ |
| `SERVICE` federated queries | Not implemented — `SILENT` returns empty, non-`SILENT` errors |

---

## See also

- [W3C SPARQL 1.1 specification](https://www.w3.org/TR/sparql11-query/)
- [`tests/sparql12_suite.rs`](../../tests/sparql12_suite.rs) (`cargo test --test sparql12_suite`) —
  organised by spec section to match this guide, with many more query examples
- [`tests/w3c_sparql11_suite.rs`](../../tests/w3c_sparql11_suite.rs) — the vendored W3C
  SPARQL 1.1 conformance suite
