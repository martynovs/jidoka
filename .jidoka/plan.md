# Plan: say in docs/self-hosting.md how to make the Forgejo API token (issue #1)

## What is asked

`docs/self-hosting.md` says an API token of `sergey/jidoka` is needed ("What it needs", third bullet) and uses it in
"The Factory" (`curl -X PUT localhost:8088/api/projects/jidoka … "token":"…"`), but not how to make one. Add a short step:
Settings > Applications on the Forge, a name, Repository and Issue set to Read and Write, Generate Token, the token is shown once.
Say that a token with no scopes is accepted by the Forge and then refused on every call, with the message the Forge gives.
Docs only, in the runbook's own style.

## The change (one file: `docs/self-hosting.md`)

No crate, test, spec, ADR or `CONTEXT.md` change.

1. Leave the bullet in "What it needs" as it is: it already says what the token must do, and the step goes where the token is used.
2. In "The Factory", just before "Track the repository, with the token, which is sealed at once:", add one short paragraph
   (prose, no numbered list: the runbook has none), in the runbook's voice (short, plain, "It says …", "what it needs is …").
   It says:
   - On the Forge, signed in as the user whose issues and repository these are: **Settings > Applications**, under
     "Generate new token" (Forgejo's own label; check it on `git.pve.local`), a name (`jidoka`, say), **repository** and **issue**
     set to **Read and write**, the rest left at no access, then **Generate token**. The token is shown once: copy it then, into the
     `"token"` of the `PUT` below.
   - A token with no scopes is accepted when it is made, and then refused on every call: the Forge answers `403` with
     `token does not have at least one of required scope(s): [read:issue]`, and the Factory, which keeps only the status, says
     `not allowed: GET /repos/sergey/jidoka/issues?…` on each poll (its log and the Failure of the Forge under
     `GET /api/projects/jidoka/failures`). Make a new token with the scopes; the Project takes it with the same `PUT`.
3. Touch nothing else in the file.

## Where the facts come from (checked, not assumed)

- The Forge is Forgejo `16.0.6+gitea-1.22.0` (`curl https://git.pve.local/api/v1/version`).
- The message: Forgejo v16.0.6, `routers/api/v1/permissions/token_requires_scopes.go`:
  `ctx.Error(http.StatusForbidden, "tokenRequiresScope", fmt.Sprintf("token does not have at least one of required scope(s): %v", requiredScopes))`.
  `requiredScopes` is printed as a Go slice, so for the issue listing it is `[read:issue]`; the body is JSON,
  `{"message":"token does not have at least one of required scope(s): [read:issue]","url":"…/api/swagger"}`.
- The first call jidoka makes is the poll's `GET /repos/{owner}/{repo}/issues?state=open&type=issues&limit=50&page=1`
  (`crates/forge-forgejo/src/adapter.rs`, `open_issues`), under Forgejo's `tokenRequiresScopes(AccessTokenScopeCategoryIssue)`
  group, at `read` for a `GET`: hence `[read:issue]`.
- What jidoka shows: `crates/forge/src/port.rs` `from_status` maps 401/403 to `Error::Denied(what)`, displayed
  `not allowed: {what}` with `what = "{method} {path}"` (`crates/forge/src/http.rs`); the Forge's body is not read.
  `crates/factory-cli/src/poll.rs` `poll` logs it as a `warn` Trouble (`crates/factory-cli/src/app.rs`) and `forge_down` keeps a
  Failure of the Forge with the same text.
- Scopes the Forge calls need: issues, comments, labels are the `issue` category; the repository and its merges are `repository`.
  Pushing goes through the Outpost's own git credentials, not this token ("What it needs", second bullet), so no other scope.

## Unsure of

- The exact labels of Forgejo 16's token form ("Generate new token", "Read and write", the "Repository and Organization Access"
  choice of public only or all, which should be left at all for a private repository). Not seen on the real Forge; the developer
  should open `https://git.pve.local/user/settings/applications` and use the labels it shows, keeping the issue's names
  (Repository, Issue, Read and Write, Generate Token) where they match.
- Whether Forgejo really accepts a form with no scope ticked. The issue says it does (it was seen); the source does not block it.
  Not reproduced here, since that means making a token on the real Forge.
- The Failure text above is read from the code, not from a run: a scopeless token was not tried against the Factory.

## Words

"API token" is the Forge's thing and already in the runbook; `CONTEXT.md` bans "token" only for a Sign-in and an Authorization,
so do not call either of those a token. Use Forge, Project, Factory, Failure as `CONTEXT.md` has them. Name no issue number in the
doc (AGENTS.md).

## How it is shown done

Docs only, so no test. Check:

- `git diff --stat` touches `docs/self-hosting.md` alone, and every changed line traces to the issue.
- The message in the doc is exactly `token does not have at least one of required scope(s): [read:issue]`, and the jidoka text is
  `not allowed: GET /repos/sergey/jidoka/issues?…`, matching the sources above.
- Optional, by a person: a token made as written lists the issues
  (`curl -H 'Authorization: token …' 'https://git.pve.local/api/v1/repos/sergey/jidoka/issues?limit=1'` answers `200`).
- `just ci check` is not needed (no Rust), but it passes unchanged if run.
