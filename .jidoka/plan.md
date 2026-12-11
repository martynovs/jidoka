# Plan: poll GitHub with conditional requests

## Goal

A poll of a GitHub repository that has not changed sends `If-None-Match` on every page of the open issues, gets 304 for each, and so
costs nothing of the primary rate limit (the facts: `docs/research/forge-apis.md`, "Conditional requests" under GitHub). What the poll
returns is the same as without it.

## What stands in the way

1. `forge::http::Client::call` sends no `If-None-Match`, reads no `ETag`, and turns any non-2xx, 304 included, into an error.
2. In production (`Poller::from_store`), `Rows::reach` in `crates/factory-cli/src/poll.rs` calls `connect` at **every** poll, so each
   poll has a new adapter. An ETag kept in the adapter alone would never be sent again, while every adapter test would still pass.

## The change

### 1. `crates/forge/src/http.rs`

Add a conditional GET to `Client` beside `call`:

```rust
/// GET `path`, saying the entity tag it was last answered with, when there is one. `None`: the Forge answered 304, it is unchanged.
/// Otherwise the JSON, with the entity tag of this answer when the Forge gave one.
pub fn get_if_changed(&self, path: &str, etag: Option<&str>) -> Result<Option<(Value, Option<String>)>, Error>
```

Move what it shares with `call` (building, running, reading the body) into a private function; do not copy it. A 304 is `None` only when
an `etag` was sent; an unasked 304 stays `Error::Bad`, as `from_status` makes it now. `call` keeps its signature and behaviour.

### 2. `crates/forge-github/src/adapter.rs`

`Github` gets `pages: Mutex<BTreeMap<String, Page>>`, keyed by the request path (it holds the repository and the page number), with
`Page { etag: String, issues: Vec<Issue>, full: bool }`.

- `open_issues` asks each page with `get_if_changed` and the cached `etag`.
- 304: take the cached `issues` and `full`.
- 200: parse as now (pull requests filtered out); cache it when the answer has an `ETag`, otherwise drop any entry for that path.
- Stop on `!full`, where `full` is the count **before** pull requests are filtered out. A 304 on page 1 must not end the loop when page 1
  was full: page 2 may have changed alone.
- `GITHUB_MAX_PAGE` stays as it is. Do not hold the lock across a request.

Nothing needs invalidating after `set_labels`, `close` or `create_issue`: GitHub's ETag changes with the content.

### 3. `crates/factory-cli/src/poll.rs`

`Rows` keeps the Projects it has reached: `Mutex<BTreeMap<String, (ProjectRow, Sealed, Arc<Project>)>>`, keyed by id.

- `reach` still reads the sealed token each time. When the row and the `Sealed` both equal the kept ones (both are `PartialEq`), it
  returns the kept `Arc<Project>`; otherwise it opens the token, connects and keeps the new one. It returns `Arc<Project>`.
- A changed token, address or repository therefore gives a new adapter with no ETags, which is needed: an ETag belongs to the token that
  got it.
- `projects()` drops the kept entries whose id is in no row, so a removed Project's token does not stay in memory.

Rows are still read at every call, so setting or removing a Project still takes effect at the next poll.

### 4. Docs

`docs/architecture.md`, the bullet "The Forge is tracked by polling": one sentence saying that GitHub's listing is asked with the ETag
each page last had, so an unchanged repository costs no rate limit. No ADR, no `CONTEXT.md` term, no API change, no new dependency.

## Tests

`crates/forge-conformance/src/suite.rs`: make `Stub` behave as a Forge with ETags, without changing `Reply` (many tests build it): a 200
to a GET carries an `ETag` hashed from the body (`std` `DefaultHasher`); a GET whose `If-None-Match` equals it is answered 304 with no
body. Add `Stub::not_modified() -> usize`, the count of 304s sent. The other two adapters send no `If-None-Match`, so their tests are
unaffected, and the GitHub conformance run now also covers "a changed repository is read again".

`crates/forge-github/tests/github.rs`:

- Over 100 open issues, with a pull request among them: the second listing equals the first, and `not_modified()` rose by the number of
  pages.
- Then change only an issue on page 2: the listing shows the change, with page 1 answered 304.
- A Forge that answers 304 to a request with no `If-None-Match` is `Error::Bad`.

`crates/factory-cli/tests/poll.rs` (the one that shows it works in production): a `github` Project in the store, `Poller::from_store`,
poll twice: the second poll is answered 304 and has no Trouble. Then `set_project` with a newly sealed token and poll: that request
carries no `If-None-Match`.

Run `just ci test` for these, then `just ci gate`.

## To check while building

That `ureq` 3, configured with `max_redirects(0)`, hands a 304 back as a response and not as an error. I could not read its source here;
the first adapter test shows it either way.

## Unsure / left out

- **The issue text.** This draft was written from the title: the planner had no access to read the issue.
- **GitHub only.** Forgejo and Gitea send no ETag; gitlab.com answers 304 but still counts it.
- **Other reads on a poll.** When an issue waits to be registered (no Outpost can run it, or no Host has room), `triage_runs` and `route`
  read `.jidoka/roles.toml` from the Forge at every poll, unconditionally. A repository with such an issue still spends rate limit while
  unchanged. Fixing it means conditional `read_file` too (and a missing file, a 404, has no ETag to send), so it is left out unless the
  issue asks for it.
- ETags live in memory: after a restart the first poll of each Project is paid.
