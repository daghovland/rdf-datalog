# Deployment

dagalog can serve a SPARQL 1.1 HTTP endpoint. This page covers running it as a server,
configuration options, authentication, and Docker deployment.

---

## Starting the server

```sh
# Empty store
dagalog --serve

# Load data at startup
dagalog --serve --data data.ttl --ontology schema.ttl

# Custom port
dagalog --serve --data data.ttl --port 8080
```

The server listens on `http://localhost:3030` by default.

**SPARQL endpoint:** `http://localhost:3030/sparql`  
**Web UI:** `http://localhost:3030`  
**Service Description:** `http://localhost:3030/sparql` (with `Accept: text/turtle`)

---

## Docker

### Quick start

```sh
# Empty store
docker run -p 3030:3030 ghcr.io/daghovland/dagalog

# Load a local file
docker run -p 3030:3030 -v ./data:/data ghcr.io/daghovland/dagalog --serve --data /data/my.ttl
```

### Build locally

```sh
git clone https://github.com/daghovland/rdf-datalog
cd rdf-datalog
docker build -t dagalog .
docker run -p 3030:3030 dagalog
```

### docker-compose

The included `docker-compose.yml` mounts `./data/` and loads `./data/dataset.ttl`:

```sh
docker compose up
```

To start with an empty store:

```sh
docker compose run --rm -p 3030:3030 dagalog --serve
```

---

## Environment variables

All CLI flags have environment variable equivalents. Environment variables are useful in
Docker, Kubernetes, and cloud deployments where you want to avoid putting secrets on the
command line.

CLI flags take precedence over environment variables.

| Variable | CLI flag | Default | Description |
|---|---|---|---|
| `DAGALOG_PORT` | `--port` | `3030` | Port to listen on |
| `DAGALOG_BASE_IRI` | `--base-iri` | `http://localhost:PORT` | Base IRI for Service Description |
| `DAGALOG_READ_ONLY` | `--read-only` | `false` | Disable all mutating endpoints |
| `DAGALOG_QUERY_TIMEOUT` | `--query-timeout` | `30` | Maximum query time in seconds |
| `DAGALOG_DATA_DIR` | `--data-dir` | *(in-memory)* | Directory for durable storage |
| `DAGALOG_NO_PERSIST` | `--no-persist` | `false` | Force in-memory mode |
| `DAGALOG_API_KEY` | `--api-key` | *(none)* | Static Bearer token |
| `DAGALOG_AUTH_READS` | `--require-auth-for-reads` | `false` | Protect reads with API key |
| `DAGALOG_OIDC_ISSUER` | `--oidc-issuer` | *(none)* | OIDC provider base URL |
| `DAGALOG_OIDC_AUDIENCE` | `--oidc-audience` | *(none)* | Expected `aud` JWT claim |
| `DAGALOG_OIDC_JWKS_URI` | `--oidc-jwks-uri` | *(auto-discovered)* | Explicit JWKS URI (skips OIDC discovery) |
| `DAGALOG_OIDC_ROLES_CLAIM` | `--oidc-roles-claim` | `roles` | JWT claim path holding the roles array |
| `DAGALOG_OIDC_READ_ROLE` | `--oidc-read-role` | `dagalog.Read` | Role name that grants read access |
| `DAGALOG_OIDC_WRITE_ROLE` | `--oidc-write-role` | `dagalog.Write` | Role name that grants write access |
| `DAGALOG_OIDC_ADMIN_ROLE` | `--oidc-admin-role` | `dagalog.Admin` | Role name that grants admin access |
| `DAGALOG_OIDC_BROWSER_CLIENT_ID` | `--oidc-browser-client-id` | *(none)* | App client ID for the in-browser sign-in button |
| `DAGALOG_OIDC_BROWSER_FLOW` | `--oidc-browser-flow` | `msal` | Which sign-in flow `--oidc-browser-client-id` activates: `msal` (Azure Entra ID via MSAL.js) or `oidc-pkce` (generic Authorization Code + PKCE, for Google/Keycloak/Auth0/any OIDC provider) |
| `DAGALOG_CORS_ALLOW_ORIGIN` | `--cors-allow-origin` | *(none)* | Origin(s) allowed to make cross-origin state-changing requests (comma-separated) |

### Loading files with durable storage

With `--data-dir`, you only load a file once. Facts from files on the command
line are saved, just like facts you upload over HTTP:

```sh
dagalog --serve --data-dir /var/lib/dagalog --data data.ttl   # first start
dagalog --serve --data-dir /var/lib/dagalog                   # from then on
```

If you keep the flag, the file is loaded again at every start, and the server
prints a warning. Loading a file again has the same effect as uploading it again:

- Facts about IRIs are not duplicated, but deleted ones come back.
- Blank nodes are duplicated. A blank node has no identity outside the document
  it was read from, so each load gives new ones.

To load a new version of a file without duplicates, replace the graph with a
`PUT` request to the
[Graph Store endpoint](https://www.w3.org/TR/sparql11-http-rdf-update/#http-put),
or use IRIs instead of blank nodes.

The exception is `--ontology` and `--rules`: their rules are not saved, so keep
those flags if you need the reasoning
([#938](https://github.com/daghovland/rdf-datalog/issues/938)).

**Upgrading:** versions where blank node labels look like `_:b1` did not save
facts from files on the command line. Start the new version once with the same
flags as before, and then leave them out. Facts from the files that you had
deleted come back at that first start, and earlier updates to blank nodes in the
files no longer apply to them.

---

## Authentication

The server supports four authentication tiers, selected at startup:

| Tier | When to use |
|---|---|
| 0 — None (default) | Local / trusted-network deployments |
| 1 — API key | Single-tenant, simple deployments |
| 2 — OIDC / JWT | Multi-user deployments (Azure Entra ID, Google, Keycloak, …) |
| 3 — Managed Identity | Service-to-service calls inside Azure (no shared credentials) |

### No authentication (Tier 0)

The default. All endpoints are open. Suitable for local development and trusted networks.

```sh
dagalog --serve --data data.ttl
```

> **Warning — default is unauthenticated and network-reachable.** With no
> `--api-key` and no OIDC configuration (the bare `docker run -p 3030:3030
> ghcr.io/daghovland/dagalog` example above), **anyone who can reach the
> port can read and write the store** — there is no login, no token, no
> per-client restriction of any kind. Do not expose this configuration
> beyond `localhost` or a network you fully trust (a private LAN, a
> container network with no other untrusted tenants). If the instance is
> reachable from anywhere a browser might also be — including via SSRF from
> another app on the same host or network — set `--api-key` (Tier 1) or
> configure OIDC (Tier 2) before deploying it.
>
> Cross-origin browser requests get a narrower default independent of the
> auth tier (see [CORS](#cors) below): state-changing methods (`POST`,
> `PUT`, `DELETE`) are not CORS-approved for any origin unless explicitly
> allow-listed via `--cors-allow-origin`, so a malicious page a victim's
> browser visits cannot blindly issue cross-origin writes even against an
> unauthenticated instance. This is a mitigation for one specific attack
> path (browser-borne cross-origin requests), not a substitute for
> authentication — non-browser clients (curl, another server, a
> same-origin script) are unaffected by CORS and can still read and write
> freely when `AuthConfig::None` is in effect. See
> [#362](https://github.com/daghovland/rdf-datalog/issues/362).

### API key (Tier 1)

Protects write endpoints with a shared Bearer token. Reads remain open by default.

```sh
dagalog --serve --data data.ttl --api-key "my-secret-key"
```

To protect reads too:

```sh
dagalog --serve --data data.ttl --api-key "my-secret-key" --require-auth-for-reads
```

Clients send the key in the `Authorization` header:

```sh
curl -H "Authorization: Bearer my-secret-key" http://localhost:3030/ds/update \
     --data "INSERT DATA { <urn:s> <urn:p> <urn:o> }" \
     -H "Content-Type: application/sparql-update"
```

### Permission model

Every request is classified into one of three permissions before the auth check runs:

| Permission | Operations |
|------------|-----------|
| `Read` | `GET /sparql`, `GET /{name}/sparql`, `GET /{name}/data`, GSP GET, admin reads |
| `Write` | `POST /{name}/update`, `POST /{name}/rml`, `PUT`/`POST`/`DELETE` on data and GSP endpoints |
| `Admin` | `POST /$/datasets` (create), `DELETE /$/datasets/{name}` (drop), `POST /$/compact` |

`Write` implies `Read`. `Admin` implies both. `--read-only` forces `Read` regardless of
credentials — no token can unlock a mutating endpoint.

### OIDC / JWT (Tier 2)

For multi-user deployments. dagalog acts as a pure resource server: it validates incoming
JWTs locally using the provider's public JWKS keys, and reads a `roles` claim to decide
`Read`/`Write`/`Admin`. No OIDC library or redirect flow runs on the dagalog side.

```sh
dagalog --serve --data data.ttl \
  --oidc-issuer "https://login.microsoftonline.com/<tenant-id>/v2.0" \
  --oidc-audience "api://dagalog"
```

#### Azure Entra ID

**Step 1 — Register the app.** Entra ID → App registrations → New registration. Name:
`dagalog`. Under *Expose an API*, set the Application ID URI (e.g. `api://dagalog`).

**Step 2 — Create app roles.** In the app registration → *App roles* → Create, with
*Allowed member types* set to **Applications + Users**:

| Display name | Value |
|---|---|
| Dagalog Read | `dagalog.Read` |
| Dagalog Write | `dagalog.Write` |
| Dagalog Admin | `dagalog.Admin` |

**Step 3 — Assign roles.** In *Enterprise applications → dagalog → Users and groups*,
assign users, security groups, or service principals to the roles above. For a service
principal calling dagalog, use *API permissions → Add permission → My APIs → dagalog →
Application permissions*, then grant admin consent.

**Step 4 — Start dagalog:**

```sh
dagalog --serve --data data.ttl \
  --oidc-issuer "https://login.microsoftonline.com/<tenant-id>/v2.0" \
  --oidc-audience "api://dagalog"
```

**Calling the API** — a service principal acquires a token with the client-credentials flow:

```sh
TOKEN=$(curl -s -X POST \
  "https://login.microsoftonline.com/<tenant-id>/oauth2/v2.0/token" \
  -d "grant_type=client_credentials" \
  -d "client_id=<client-id>" \
  -d "client_secret=<secret>" \
  -d "scope=api://dagalog/.default" \
  | jq -r .access_token)

curl -H "Authorization: Bearer $TOKEN" \
     "http://localhost:3030/sparql?query=SELECT+*+WHERE+%7B%7D"
```

**Browser sign-in** — set `--oidc-browser-client-id` to the app registration's/OAuth
client's client ID to enable a *Sign in* button in the browser UI. `--oidc-browser-flow`
picks which flow it uses:

- `msal` (default) — Microsoft's MSAL.js library; an interactive popup flow with
  automatic silent token refresh. Only applies to Azure Entra ID.
- `oidc-pkce` — a standards-compliant Authorization Code + PKCE flow implemented
  directly against the provider's `/.well-known/openid-configuration` discovery
  document (no SDK dependency); works against any OIDC provider (Google, Keycloak,
  Auth0, …). Uses a full-page redirect rather than a popup, and the Bearer credential
  sent to dagalog is the **ID token**, not the access token — so `--oidc-audience`
  should be set to the OAuth client ID for this flow (see the Google example above).
  There is no silent token refresh; re-running sign-in is the only way to renew an
  expired token. See [issue #531](https://github.com/daghovland/rdf-datalog/issues/531).

### Managed Identity (Tier 3)

For service-to-service calls inside Azure — one Azure resource (a Container App, a
Function, an AKS pod) calling dagalog without any shared secret. Managed Identity is
relevant in two directions:

**Incoming — dagalog as a resource server.** A calling service authenticates with its own
Managed Identity and obtains a token for `api://dagalog` from the Azure Instance Metadata
Service (IMDS) instead of a client secret:

```sh
# Inside the Azure-hosted caller:
curl "http://169.254.169.254/metadata/identity/oauth2/token?\
      api-version=2018-02-01&resource=api://dagalog" \
     -H Metadata:true
```

The resulting token is a standard Entra ID JWT — dagalog validates it with the exact same
`--oidc-issuer`/`--oidc-audience` configuration as [Azure Entra ID](#azure-entra-id) above,
no separate flags or code path. Two Entra ID setup details are easy to miss, and both fail
closed (401/403) rather than erroring loudly, which can look like a dagalog bug if you
don't know to check them:

1. **Token issuer version.** Classic IMDS tokens (the `resource=` form above) carry the
   **v1.0** issuer `https://sts.windows.net/<tenant-id>/` by default, not the v2.0 issuer
   dagalog expects from `--oidc-issuer https://login.microsoftonline.com/<tenant-id>/v2.0`.
   Pick one fix:
   - **Preferred:** in the dagalog app registration (the *resource* app, not the caller) →
     *Manifest*, set `api.requestedAccessTokenVersion` (or `accessTokenAcceptedVersion` on
     older portal views) to `2`. All tokens issued for `api://dagalog` then carry the v2.0
     issuer and the `--oidc-issuer .../v2.0` form above works unchanged.
   - **Alternative**, if you can't edit the manifest (e.g. a shared/multi-tenant app):
     point dagalog at the v1.0 issuer instead — `--oidc-issuer
     https://sts.windows.net/<tenant-id>/`. OIDC discovery works against this issuer too,
     so no `--oidc-jwks-uri` override is needed; audience and roles-claim config are
     unaffected.
2. **Role assignment for a Managed Identity doesn't go through *App registrations*** — a
   Managed Identity has no app registration entry, so the Tier 2 walkthrough above (*Users
   and groups*, *API permissions*) doesn't reach it. Assign the app role via Microsoft
   Graph instead:
   ```sh
   # $MI_OBJECT_ID: the Managed Identity's service principal object ID
   #   (Azure portal -> the calling resource -> Identity -> Object (principal) ID)
   # $DAGALOG_SP_ID: dagalog app registration's service principal object ID
   # $ROLE_ID: the app role's ID (from dagalog's app manifest "appRoles")
   az rest --method POST \
     --uri "https://graph.microsoft.com/v1.0/servicePrincipals/$MI_OBJECT_ID/appRoleAssignments" \
     --body "{\"principalId\": \"$MI_OBJECT_ID\", \"resourceId\": \"$DAGALOG_SP_ID\", \"appRoleId\": \"$ROLE_ID\"}"
   ```
   Without this, the token is valid (issuer/audience/signature all check out) but carries
   no `roles` claim, and every request gets `403 InsufficientRole` — easy to mistake for a
   misconfigured `--oidc-roles-claim`.

The `OidcConfig::azure(tenant_id, audience)` convenience constructor (see
[Library usage](#library-usage) below) documents which token version it expects.

**Outgoing — dagalog calling Azure services.** The other direction — dagalog itself using
its own Managed Identity to reach an Azure service, e.g. reading/writing persistence
snapshots to Azure Blob Storage instead of local disk — is not yet implemented; it depends
on persistence backends other than local disk, which are separate future work. See
[`docs/plans/AUTH.md`](../plans/AUTH.md#outgoing-dagalog-calling-azure-services) for the
design sketch.

#### Google

Google issues standard RS256 JWTs for service accounts and Identity Platform users. Google
JWTs carry no application roles by default, so map a custom claim (Workspace custom
attribute, or an IAP policy) into a top-level claim such as `dagalog_roles`:

```sh
dagalog --serve --data data.ttl \
  --oidc-issuer "https://accounts.google.com" \
  --oidc-audience "https://dagalog.example.com" \
  --oidc-roles-claim "dagalog_roles"
```

```sh
curl -H "Authorization: Bearer $(gcloud auth print-identity-token \
       --audiences=https://dagalog.example.com)" \
     "https://dagalog.example.com/sparql?query=SELECT+*+WHERE+%7B%7D"
```

#### Keycloak, Auth0, and other providers

Any standard OIDC provider works the same way; role claim path and role names are
configurable so you can reuse names already defined in your identity provider:

```sh
dagalog --serve \
  --oidc-issuer "https://keycloak.example.com/realms/myrealm" \
  --oidc-audience "dagalog" \
  --oidc-roles-claim "realm_access.roles" \
  --oidc-read-role  "my-read-role" \
  --oidc-write-role "my-write-role" \
  --oidc-admin-role "my-admin-role"
```

Keycloak nests realm roles inside `realm_access.roles`; the roles-claim path supports
dot-separated nesting for providers that structure claims this way.

#### Auth config endpoint

`GET /auth/config` is always public and returns the active auth mode, which the browser
UI uses to decide what sign-in option to show:

```sh
curl http://localhost:3030/auth/config
# {"mode":"oidc","oidc":{"issuer":"https://…","audience":"api://dagalog"}}
```

#### Library usage

```rust
# #[allow(unused_imports)]
use sparql_endpoint::{AuthConfig, Config, OidcConfig, serve};

// Azure Entra ID convenience constructor:
let config = Config {
    auth: AuthConfig::Oidc(OidcConfig::azure("<tenant-id>", "api://dagalog")),
    ..Config::default()
};
# let _ = &config;

// Generic OIDC (Google, Keycloak, Auth0, …):
let config = Config {
    auth: AuthConfig::Oidc(OidcConfig {
        issuer:      "https://accounts.google.com".to_owned(),
        jwks_uri:    None,                       // auto-discovered
        audience:    "https://dagalog.example.com".to_owned(),
        roles_claim: "dagalog_roles".to_owned(),
        read_role:   "dagalog.Read".to_owned(),
        write_role:  "dagalog.Write".to_owned(),
        admin_role:  "dagalog.Admin".to_owned(),
        browser_client_id: None,
        // Generic OIDC PKCE flow (not MSAL.js) — see "Browser sign-in" below.
        browser_flow: sparql_endpoint::BrowserFlow::OidcPkce,
    }),
    ..Config::default()
};
# let _ = &config;
```

---

## CORS

The server always sends CORS headers, split by whether the method mutates state:

- **Safe methods** (`GET`, `HEAD`) are approved for any origin. `allow_credentials`
  is never set, so no cookies/session credentials can be leaked cross-origin — this
  just lets a web UI hosted on a different origin query the endpoint.
- **State-changing methods** (`POST`, `PUT`, `DELETE` — SPARQL Update, Graph Store
  Protocol writes, admin API) are approved only for an origin present in an explicit
  allow-list. **By default this list is empty**, so no cross-origin state-changing
  request gets a CORS-approving preflight response, regardless of the auth tier in
  effect (Tier 0/1/2). This is independent of authentication: it blocks one specific
  attack path (a malicious page in a victim's browser issuing blind cross-origin
  writes against a reachable instance), not a replacement for it — non-browser
  clients are unaffected by CORS.

To allow a specific origin (e.g. a web UI on a different domain) to issue
cross-origin state-changing requests:

```sh
dagalog --serve --data data.ttl \
  --cors-allow-origin "https://my-ui.example.com"
```

Repeat the flag or comma-separate multiple origins:

```sh
dagalog --serve --data data.ttl \
  --cors-allow-origin "https://a.example.com,https://b.example.com"
```

See [#362](https://github.com/daghovland/rdf-datalog/issues/362).

---

## Read-only mode

Start dagalog with `--read-only` to disable all mutating endpoints (SPARQL Update,
Graph Store Protocol writes, admin API). Useful when serving a static dataset:

```sh
dagalog --serve --data data.ttl --read-only
```

---

## HTTP API reference

### Root endpoints

| Route | Description |
|---|---|
| `GET /` | Browser UI (query + upload) |
| `GET /sparql?query=<encoded>` | SPARQL 1.1 SELECT / ASK / CONSTRUCT |
| `POST /sparql` (`application/sparql-query`) | SPARQL 1.1 query (direct body) |
| `POST /sparql` (`application/x-www-form-urlencoded`) | SPARQL 1.1 query or update (form body) |
| `POST /sparql` (`application/sparql-update`) | SPARQL 1.1 Update (direct body) |
| `GET /sparql` (no `query=`) | SPARQL 1.1 Service Description (Turtle) |
| `GET /.well-known/void`, `GET /void` | VoID dataset description |
| `POST /upload` | Load Turtle data into the default graph (legacy alias) |
| `GET /swagger-ui/` | Interactive OpenAPI docs (developer-facing, distinct from the browser UI at `/`) — see [#386](https://github.com/daghovland/rdf-datalog/issues/386) |
| `GET /api-docs/openapi.json` | Generated OpenAPI 3 spec covering the SPARQL Protocol, Graph Store Protocol, and admin routes below |

Response format for SELECT/ASK is negotiated via `Accept`: `application/sparql-results+json`
(default), `application/sparql-results+xml`, or `text/csv`; unrecognised formats get
`406 Not Acceptable`. All responses carry an `ETag` based on the dataset's write generation
counter, so conditional `If-None-Match` requests work for caching.

### Graph Store Protocol (GSP)

| Route | Description |
|---|---|
| `GET`/`PUT`/`POST`/`DELETE`/`HEAD` `/rdf-graph-store?default` or `?graph=<iri>` | Retrieve / replace / merge into / delete / check a graph |
| `POST /rdf-graph-store` | Create a new graph (server-assigned IRI, returned in `Location`) |
| `GET`/`PUT` `/rdf-graphs/{name}` | Direct graph identification (§4.1) |

Output format is negotiated via `Accept`: Turtle (default), N-Triples, N-Quads, TriG, or
JSON-LD.

### Fuseki-compatible per-dataset routes

The server exposes a `default` dataset at `/ds`, plus any created via the admin API:

| Route | Description |
|---|---|
| `GET`/`POST` `/{name}/sparql` or `/{name}/query` | SPARQL SELECT |
| `POST /{name}/update` | SPARQL Update |
| `POST /{name}/rml` | Apply an RML mapping (`multipart/form-data`), merge into the dataset |
| `POST /{name}/rules` (`text/x-datalog` or `text/plain`) | Load/replace the dataset's live Datalog ruleset |
| `GET\|PUT\|POST\|DELETE\|HEAD /{name}/data` | GSP read-write |
| `GET\|HEAD /{name}/get` | GSP read-only |

`POST /rml/map` (root-level, not dataset-scoped) applies an RML mapping and returns the
generated RDF directly, touching no dataset — see the
[RML mapping guide](rml-mapping.md#applying-mappings-over-http).

`POST /{name}/rules` parses the request body with the same Datalog parser used for
`--rules`/`Config::initial_rules` at startup, then **replaces** the dataset's entire
reasoner: any previously-loaded ruleset is discarded and the new one is fully
re-materialised from the dataset's current base facts. Works for a dataset that never had
a reasoner before (one is created lazily) as well as one that already has one, whether
from startup config or an earlier call to this same endpoint. An empty body clears the
ruleset entirely (unload). Returns `200` with `{"rules_loaded": N}` on success, `400` on a
parse error (the dataset is left untouched), `404` if the dataset doesn't exist, `403` in
read-only mode, and `409` if the new ruleset is contradictory over the existing data. See
[#390](https://github.com/daghovland/rdf-datalog/issues/390).

### Admin API (`/$/…`)

| Route | Description |
|---|---|
| `GET /$/ping` | Liveness check |
| `GET /$/ready` | Readiness check |
| `GET /$/server` | Server info (version, dataset list) |
| `GET /$/datasets` | List all datasets |
| `POST /$/datasets` | Create a dataset (form body: `dbName=…&dbType=mem`) |
| `GET /$/datasets/{name}` | Dataset info |
| `DELETE /$/datasets/{name}` | Drop a dataset |
| `POST /$/compact` | Rewrite the persistence changelog |

`/$/ping` and `/$/ready` are both true liveness *and* readiness checks in
this deployment: the server binds its TCP listener before running all
startup work (changelog replay, initial reasoner materialisation, dataset
registry construction) and only starts routing HTTP requests — including
to these two routes — once that work is complete, so a 200 response can
never precede full readiness. There is no separate "started but not
ready" state to distinguish, so container-orchestration tooling (e.g.
Testcontainers, Kubernetes readiness/liveness probes) can poll either
route interchangeably instead of relying on a bare TCP-port check, which
can observe the socket before the server is actually serving requests
(see [#414](https://github.com/daghovland/rdf-datalog/issues/414)).

`POST /$/datasets` also accepts `Content-Type: text/turtle` as a
Fuseki-compatible alternative to the form-body variant, for clients (such as
Apache Jena's Fuseki admin tooling) that create datasets from an assembler
document, e.g.:

```turtle
@prefix fuseki: <http://jena.apache.org/fuseki#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix ja: <http://jena.hpl.hp.com/2005/11/Assembler#> .

<#service> rdf:type fuseki:Service ;
    fuseki:name "my-dataset" ;
    fuseki:dataset <#dataset> .

<#dataset> rdf:type ja:MemoryDataset .
```

This is a narrow compatibility path, not a general Fuseki assembler
implementation. The request body is parsed as real Turtle (not a substring
search), and the `fuseki:name` literal is extracted via a triple-pattern
lookup, so equally-valid Turtle written differently — a different prefix
binding, different statement order, different whitespace — is handled
correctly. A syntactically invalid payload is rejected with
`400 Bad Request` and the Turtle parser's own error message; a
syntactically valid payload that never declares `fuseki:name` is also
rejected with `400 Bad Request`.

The server still does not honor everything a full Fuseki assembler
document can declare: every dataset created this way is an in-memory
dataset, identical to `dbType=mem` via the form-body API, regardless of
the declared `ja:...` dataset type, and `fuseki:endpoint` configuration in
the payload has no effect on the server's fixed set of dataset-scoped
routes. Unlike before, this is no longer silent — the server logs a
`WARN`-level message naming the declared (and unsupported) dataset type,
and another when `fuseki:endpoint` blocks are present, so operators get a
signal instead of the config quietly vanishing. See
[#415](https://github.com/daghovland/rdf-datalog/issues/415).

### Library usage

```rust,no_run
use std::sync::Arc;
use tokio::sync::RwLock;
use dag_rdf::Datastore;
# #[allow(unused_imports)]
use sparql_endpoint::{AuthConfig, Config, serve};

#[tokio::main]
async fn main() {
    let mut store = Datastore::new(1_000_000);
    // load data, apply reasoning, apply rules …

    let config = Config::default(); // 0.0.0.0:3030, no auth

    serve(Arc::new(RwLock::new(store)), config).await.unwrap();
}
```

---

## Query timeout

Prevent runaway queries from hanging the server:

```sh
dagalog --serve --data data.ttl --query-timeout 10   # 10-second limit
```

Default is 30 seconds. Set to `0` to disable the timeout (not recommended for public endpoints).
