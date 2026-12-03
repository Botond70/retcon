# Retcon — a time-travelling canon tracker API

> **Excerpt.** Retcon is a RESTful hypermedia API for keeping track of the canon of a
> fictional world — a tabletop campaign, a novel series, a shared worldbuilding project.
> Characters, places, factions and events are linked *entries*. Every edit creates a new,
> immutable version; nothing is ever overwritten. Any client can step back to any moment —
> for example "the world as it was in session 5" — and keep browsing the **entire linked
> graph as it existed then**, using nothing but standard HTTP and hypermedia links.
> Worlds can be forked into alternate timelines, and the game master can keep secrets
> that players cannot read — until the reveal.
>
> The time-travel mechanism is the [Memento protocol (RFC 7089)](https://www.rfc-editor.org/info/rfc7089),
> the same standard web archives use. Its twist here is **time-consistent hypermedia**:
> once a client enters the past, every link the server hands out stays pinned to that
> moment, so a client that only follows links never accidentally drifts back to the present.
>
> The server is written in Rust (axum + SQLite), and is built so that the HTTP rules are
> enforced by types: a write handler cannot skip its `If-Match` precondition, cannot emit
> an error that is not RFC 9457 Problem Details, and the version history cannot be
> modified — not by the code, and not by the database (an append-only trigger rejects it).

The rest of this document describes how the implementation keeps the promises made in the
excerpt above.

---

## Contents

1. [Quick start](#quick-start)
2. [Users](#users)
3. [Domain model](#domain-model)
4. [Resources](#resources)
5. [Time travel (Memento)](#time-travel-memento)
6. [Forks — alternate timelines](#forks--alternate-timelines)
7. [Secrets and authorization](#secrets-and-authorization)
8. [REST architectural constraints](#rest-architectural-constraints)
9. [Richardson Maturity Model level 3 / HATEOAS](#richardson-maturity-model-level-3--hateoas)
10. [Representations and content negotiation](#representations-and-content-negotiation)
11. [HTTP methods](#http-methods)
12. [Status codes and errors](#status-codes-and-errors)
13. [Caching and conditional requests](#caching-and-conditional-requests)
14. [Security: CORS and CSP](#security-cors-and-csp)
15. [API documentation](#api-documentation)
16. [Bruno collection](#bruno-collection)
17. [Project layout](#project-layout)

---

## Quick start

```bash
cargo run --release
```

The server listens on `http://localhost:8080` (override with `RETCON_ADDR`) and stores its
data in `retcon.db` (override with `DATABASE_URL`, e.g. `sqlite://data/retcon.db?mode=rwc`).
Migrations run automatically on start-up, and the demo users are seeded on the first run.
Data survives restarts — delete `retcon.db` to start over.

To populate a short, four-day story with version history and session checkpoints, start the
server once to initialize the database and demo users, then run this in another terminal:

```bash
bash scripts/seed_demo.sh
```

The script uses `DATABASE_URL` when set (otherwise `retcon.db`) and requires the `sqlite3`
CLI. It is safe to run again: an existing Blackwater demo is left unchanged. The story is
stored as progressively updated entry versions, with each day marking a new version; Alice
can browse its sessions and mementos, while Bob sees the Day 4 reveal but not the earlier
secret account.

| What | Where |
|---|---|
| API entry point | `GET http://localhost:8080/` |
| Swagger UI | `http://localhost:8080/docs` |
| OpenAPI description | `http://localhost:8080/openapi.yaml` |

Environment variables:

| Variable | Default | Meaning |
|---|---|---|
| `RETCON_ADDR` | `0.0.0.0:8080` | Listen address |
| `DATABASE_URL` | `sqlite://retcon.db?mode=rwc` | SQLite database |
| `RETCON_CORS_ORIGINS` | `http://localhost:3000,http://localhost:5173,http://localhost:8080` | Comma-separated list of origins allowed by CORS |
| `RUST_LOG` | `retcon=info,tower_http=info` | Log filter |

## Users

Authentication is HTTP Basic. These are hardcoded **demo** users, seeded on first start
(passwords are stored as Argon2 hashes):

| Username | Password | Role | Can do |
|---|---|---|---|
| `gm_alice` | `alice-pass` | `gm` | Create worlds; full control over her own worlds |
| `gm_carol` | `carol-pass` | `gm` | Same as Alice, for her own worlds |
| `player_bob` | `bob-pass` | `player` | Read non-secret canon, fork worlds into his own timelines |
| `admin` | `admin-pass` | `admin` | Everything, in every world |

## Domain model

- A **world** is a campaign or setting. It has an owner (its game master).
- An **entry** is one piece of canon: a `character`, `place`, `faction`, `event`, `item` or `lore`.
  An entry has a name, a summary, a body, a `secret` flag and a list of **relationships**
  to other entries of the same world (`{"type": "member-of", "target": 12}`).
- Every change to an entry appends a new **version**. Versions are immutable. Deleting an
  entry appends a *tombstone* version — the past still remembers it.
- A **session** is a named point in time in a world ("Session 5 — The Ashen Gate"). It links
  to the world exactly as it was at that moment.
- A **fork** is a new world created from an existing one, optionally at a past moment,
  representing an alternate timeline. It links back to where it came from.

## Resources

| Resource | URI | Methods |
|---|---|---|
| Entry point | `/` | GET, HEAD, OPTIONS |
| Users | `/users` | GET, HEAD, OPTIONS |
| User | `/users/{username}` | GET, HEAD, OPTIONS |
| Worlds | `/worlds` | GET, HEAD, POST, OPTIONS |
| World | `/worlds/{w}` | GET, HEAD, PATCH, OPTIONS |
| Entries | `/worlds/{w}/entries` | GET, HEAD, POST, OPTIONS |
| Entry | `/worlds/{w}/entries/{e}` | GET, HEAD, PATCH, DELETE, OPTIONS |
| Relationships | `/worlds/{w}/entries/{e}/relationships` | GET, HEAD, OPTIONS |
| Versions (TimeMap) | `/worlds/{w}/entries/{e}/versions` | GET, HEAD, OPTIONS |
| Version (Memento) | `/worlds/{w}/entries/{e}/versions/{n}` | GET, HEAD, OPTIONS |
| Sessions | `/worlds/{w}/sessions` | GET, HEAD, POST, OPTIONS |
| Session | `/worlds/{w}/sessions/{s}` | GET, HEAD, DELETE, OPTIONS |
| Forks | `/worlds/{w}/forks` | GET, HEAD, POST, OPTIONS |

That is thirteen URI patterns and seven distinct kinds of entities (users, worlds, entries,
relationships, versions, sessions, forks), related to each other through links.

Collections of worlds and entries are paginated with `?page=` and `?size=` (default 20,
max 100) and carry `first`, `prev`, `next` and `last` links. Entries can be filtered with
`?kind=character`, worlds with `?owner=gm_alice`.

## Time travel (Memento)

Retcon implements the [Memento](https://www.rfc-editor.org/info/rfc7089) roles like this:

| Memento role | Retcon resource |
|---|---|
| **Original resource** (URI-R) | `/worlds/{w}/entries/{e}` — the current entry |
| **TimeGate** (URI-G) | The original resource itself (RFC 7089 pattern 2.1) |
| **TimeMap** (URI-T) | `/worlds/{w}/entries/{e}/versions` |
| **Memento** (URI-M) | `/worlds/{w}/entries/{e}/versions/{n}` |

**Datetime negotiation.** A `GET` on an entry with an `Accept-Datetime` header answers
`302 Found` with `Location` set to the version that was current at that moment, plus
`Vary: Accept-Datetime` and a `Link` header pointing to the original, the TimeGate and the
TimeMap. Mementos answer with a `Memento-Datetime` header.

**Time-consistent hypermedia.** A link cannot carry a request header, so the API also
accepts the requested moment in the URI: `?at=2026-10-01T18:00:00.000Z` (RFC 3339).
`/worlds/{w}/entries/{e}?at=…` behaves exactly like sending `Accept-Datetime` (it is a
TimeGate) and `/worlds/{w}/entries?at=…` is the entry collection *as it was then*. Every
link inside a memento or a pinned collection is itself pinned to the same moment: the
related entries, the relationships, the collection. Like a web archive rewriting the links
inside an archived page, the server keeps the client in the past — the client only ever
follows `_links`.

A **session** links to its moment with a `memento` link, so "show me the world as of
session 5" is a single link to follow.

Because old versions can never change, mementos and pinned past views are served with
`Cache-Control: immutable` and a one-year `max-age` (once the moment is more than two
seconds old, so that no in-flight write can still land before it).

**What the players knew.** Secrecy is evaluated *per version*. If a GM later marks a public
entry as secret, players can still travel back and read what was public at the time —
but never the secret versions.

## Forks — alternate timelines

`POST /worlds/{w}/forks` creates a new world owned by the caller and copies every entry
the caller can see — as of now, or as of `"at"` in the request body. Relationships are
re-pointed at the copies. The fork links back with `via` (to the world it came from) and
each copied entry links back with `via` to its source entry. `GET /worlds/{w}/forks` lists
every timeline that branched off a world.

## Secrets and authorization

| Operation | Anonymous | `player` | `gm` (owner) | `gm` (not owner) | `admin` |
|---|---|---|---|---|---|
| Read public canon | ✓ | ✓ | ✓ | ✓ | ✓ |
| Read a secret entry/version | 401 | 403 | ✓ | 403 | ✓ |
| Create a world | 401 | 403 | ✓ | ✓ | ✓ |
| Fork a world | 401 | ✓ | ✓ | ✓ | ✓ |
| Create/edit/delete entries, sessions, edit world | 401 | 403 | ✓ | 403 | ✓ |

Secret entries are left out of collections for users who cannot read them. Links to
operations (`edit`) only appear in a representation if the current user is allowed to use
them, so the hypermedia itself reflects the user's permissions.

Invalid credentials are always `401` (with `WWW-Authenticate: Basic realm="retcon"`) — even
on public resources — so a typo in a password is never silently ignored.

## REST architectural constraints

**Client–server.** The server only exposes resources over HTTP; it has no idea how a
client presents them. Swagger UI, Bruno and `curl` are all just clients. The two sides
evolve independently: clients are coupled only to media types and link relations, not to
URI layout.

**Stateless.** The server keeps no session state. Every request carries everything needed
to process it: credentials in the `Authorization` header (HTTP Basic, verified on each
request), the requested representation in `Accept`, the requested moment in time in
`Accept-Datetime` or `?at=`, the page in `?page=`, and the expected version in `If-Match`.
There are no cookies and no server-side sessions. (The *game* sessions are ordinary
resources stored in the database, not connection state.)

**Cache.** Every `GET` response states its cacheability with `Cache-Control`. Mementos
are `immutable`; current resources are `no-cache` with strong `ETag`s (and `Last-Modified`
on entries), so caches revalidate with conditional requests and get `304 Not Modified`.
Responses that depend on the user are marked `private`; `Vary: Accept, Authorization,
Accept-Datetime` is sent where it applies.

**Uniform interface.**
- *Identification of resources*: every world, entry, version, session, user and fork list
  has its own URI; even a moment in time is identified by a URI (`?at=`).
- *Manipulation through representations*: clients change state by sending representations
  (`application/json` for `POST`, `application/merge-patch+json` for `PATCH`).
- *Self-descriptive messages*: standard methods, status codes, media types
  (`application/hal+json`, `application/hal+xml`, `application/problem+json`),
  and standard headers (`ETag`, `If-Match`, `Memento-Datetime`, `Link`, `Allow`,
  `Accept-Patch`, `Accept-Post`).
- *Hypermedia as the engine of application state*: see the next section.

**Layered system.** A client cannot tell whether it talks to the origin or an
intermediary. Responses are designed to be handled correctly by shared caches and proxies
(explicit `Cache-Control`, `Vary`, `private` for personalized content), and the service can
be put behind a reverse proxy or CDN unchanged — the immutable mementos are an ideal fit for
one.

**Code on demand (optional).** Not used by the API. The only executable code served is the
Swagger UI documentation page.

## Richardson Maturity Model level 3 / HATEOAS

- **Level 1 – resources**: thirteen URI patterns, one per resource.
- **Level 2 – HTTP verbs**: methods with their RFC 9110 semantics, status codes,
  conditional requests.
- **Level 3 – hypermedia**: every representation is [HAL](https://www.ietf.org/archive/id/draft-kelly-json-hal-11.html).
  A client starts at `/` and can reach every resource by following `_links`; available
  operations are advertised by links (`edit`) and by `OPTIONS` (`Allow`, `Accept-Patch`,
  `Accept-Post`).

**IANA-registered link relations used:**

| Relation | Used for |
|---|---|
| `self` | Every resource |
| `collection` / `item` | Collections ↔ members |
| `up` | Parent resource (entry → world) |
| `author` | Owner of a world, author of a version |
| `edit` | Present only if the user may modify/delete the resource |
| `related` | Relationship targets (pinned in time inside mementos) |
| `via` | Fork → source world, copied entry → source entry |
| `first`, `prev`, `next`, `last` | Pagination, first/last memento |
| `original` | Memento → current entry (RFC 7089) |
| `timegate` | Datetime negotiation endpoint (RFC 7089) |
| `timemap` | List of mementos (RFC 7089) |
| `memento` | Session → world as of that session; TimeMap → its mementos |
| `version-history` | Entry → its versions (RFC 5829) |
| `latest-version` | Memento → current version (RFC 5829) |
| `predecessor-version` / `successor-version` | Navigation between versions (RFC 5829) |
| `service-desc` / `service-doc` | Entry point → OpenAPI description / Swagger UI (RFC 8631) |

Relations with no registered equivalent use the HAL CURIE `rc:` (`rc:worlds`, `rc:users`,
`rc:me`, `rc:entries`, `rc:sessions`, `rc:forks`, `rc:relationships`, `rc:fork-point`),
which expands to `/docs/rels/{rel}` (a plain-text description of each relation).

## Representations and content negotiation

| `Accept` | Response `Content-Type` |
|---|---|
| *(none)*, `*/*`, `application/hal+json` | `application/hal+json` |
| `application/json` | `application/json` (same HAL document) |
| `application/hal+xml` | `application/hal+xml` |
| `application/xml` | `application/xml` (same HAL-XML document) |
| anything else | `406 Not Acceptable` |

Quality values (`q=`) are honoured. Errors follow the same preference:
`application/problem+xml` for XML clients, `application/problem+json` otherwise.

## HTTP methods

- `OPTIONS` on every resource → `204` with `Allow` (and `Accept-Patch` / `Accept-Post`).
- `GET`/`HEAD` on every resource. `HEAD` returns exactly the headers of `GET`, including
  `ETag` and `Content-Length`.
- `POST` creates subordinate resources (worlds, entries, sessions, forks): `201 Created` +
  `Location`. Not idempotent.
- `PATCH` with **JSON Merge Patch** (RFC 7396, `application/merge-patch+json`) on entries
  and worlds. Patching an entry appends a version.
- `DELETE` on entries (tombstone) and sessions → `204`. Repeating a `DELETE` on an entry
  answers `410 Gone`.

## Status codes and errors

| Code | When |
|---|---|
| `200`, `201` + `Location`, `204` | Success |
| `302` | Datetime negotiation (TimeGate → Memento) |
| `304` | Conditional `GET` matched |
| `400` | Malformed JSON, bad parameter |
| `401` | Missing/invalid credentials (with `WWW-Authenticate`) |
| `403` | Authenticated but not allowed (secret entry, someone else's world) |
| `404` | No such resource, or nothing existed at the requested time |
| `405` | Method not supported (with `Allow`) |
| `406` | No acceptable representation |
| `410` | Entry was deleted |
| `412` | `If-Match` does not match the current version (lost-update protection) |
| `415` | Wrong request `Content-Type` (with `Accept-Post`/`Accept-Patch`) |
| `422` | Well-formed but invalid content (unknown kind, dangling relationship) |
| `428` | `PATCH`/`DELETE` on an entry or world without `If-Match` |

Every error is an [RFC 9457](https://www.rfc-editor.org/info/rfc9457) problem document.
Retcon-specific problem types use `tag:` URIs, e.g.
`tag:retcon.local,2026:problems/version-conflict`. Errors produced by the framework itself
(unknown route, `405`, path parsing) are converted into problem documents too.

## Caching and conditional requests

| Resource | `Cache-Control` | Validators |
|---|---|---|
| Current entries, worlds, collections | `no-cache` (`private, no-cache` when authenticated) | strong `ETag`; `Last-Modified` on entries |
| Mementos, `?at=` views of the past | `public, max-age=31536000, immutable` (`private` when authenticated) | strong `ETag`, `Last-Modified` = `Memento-Datetime` |
| Swagger UI, OpenAPI | `public, max-age=300` | `ETag` |
| Errors | `no-store` | — |

The `ETag` is a hash of the exact representation bytes, so it differs between JSON and XML
and between users who see different links. `If-None-Match` and `If-Modified-Since`
yield `304`. Writes to entries and worlds **require** `If-Match` (`428` if missing,
`412` if stale) — two GMs cannot silently overwrite each other's lore.

## Security: CORS and CSP

- **CORS** applies to every route, including authenticated ones (`src/http/cors.rs`). Only real
  preflights (`OPTIONS` + `Origin` + `Access-Control-Request-Method`) are answered by the CORS
  layer — a plain `OPTIONS` still reaches the resource and gets its `Allow` header. Preflights are answered,
  credentials are allowed for the configured origins (`RETCON_CORS_ORIGINS`; wildcards are
  not combinable with credentials), and `ETag`, `Location`, `Link`, `Memento-Datetime`,
  `Last-Modified`, `Allow`, `Accept-Patch`, `Accept-Post`, `WWW-Authenticate` are exposed to
  scripts.
- **Content-Security-Policy** on every response. The API sends
  `default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`.
  The Swagger UI page needs a looser one (scripts and styles from its CDN, inline styles,
  `connect-src 'self'`), which is set on the docs routes only.
- Also: `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`.

## API documentation

`openapi.yaml` (OpenAPI 3.1) documents every resource, operation, parameter, header,
request and response format, status code and the Basic authentication scheme. It is served
at `/openapi.yaml` and rendered by Swagger UI at `/docs`.

## Bruno collection

The `bruno/` folder is a [Bruno](https://www.usebruno.com/) collection. Open it in Bruno,
select the `local` environment and run it top to bottom: it tells the story of the
*Ashfall* campaign and demonstrates every requirement, including the error cases and the
conditional requests. Requests save values (ids, ETags, timestamps) into variables for the
following steps, and each request has assertions (72 requests). Requests that check a
`302` from a TimeGate turn off redirect following in their own settings. Some requests wait
~1 s in a pre-request script so that versions land in distinct seconds (HTTP dates have
one-second resolution).

1. **Discovery** — entry point, `OPTIONS`, `HEAD`, CORS preflight.
2. **Ashfall** — Alice creates the world, the entries and records *Session 5*.
3. **Caching** — `304` with `If-None-Match` and `If-Modified-Since`.
4. **Secrets** — `401` vs `403`.
5. **The retcon** — the lich reveal via Merge Patch, `428`, `412`.
6. **Time travel** — `Accept-Datetime`, `?at=`, the session's `memento` link, pinned links.
7. **Alternate timeline** — Bob forks the world as of session 5.
8. **Deletion** — tombstone, `410`, the past still remembers.
9. **Content negotiation & errors** — XML, `406`, `415`, `422`, `404`, `405`.

## Project layout

```
retcon/
├── Cargo.toml
├── migrations/          SQLite schema, including the append-only trigger
├── openapi.yaml         OpenAPI 3.1 description
├── static/              Swagger UI page (assets from the jsDelivr CDN)
├── src/
│   ├── main.rs          configuration, start-up, router and middleware stack
│   ├── db.rs            persistence: users, worlds, entries, versions, sessions
│   ├── domain.rs        validated domain types (EntryContent, Kind, Role…)
│   ├── http/
│   │   ├── auth.rs        stateless Basic authentication extractors
│   │   ├── conditional.rs ETag / Last-Modified / 304 / HEAD middleware
│   │   ├── cors.rs        CORS (preflight + actual requests)
│   │   ├── hal.rs         typed link relations and HAL (JSON + XML) rendering
│   │   ├── negotiate.rs   Accept / Content-Type negotiation
│   │   ├── precondition.rs If-Match extractor (428) and check (412)
│   │   └── problem.rs     ApiError → RFC 9457 problem details
│   └── routes/          one module per resource family
└── bruno/               Bruno collection
```
