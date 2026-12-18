# Jidoka develops itself

How to run a Factory and an Outpost on this machine so that Claude Code and Pi work on the issues of this repository. It is the
runbook of the first run; what it needs is what no test could give: a Forge, and the logins of the Agents.

## What it needs

- The two programs, `jidoka-factory` and `jidoka-outpost`, built for this machine: `cargo build --release -p jidoka-factory-cli -p
  jidoka-outpost-cli` is the one build that Rust's rule of "wrq only" allows here, and `target/release/` then holds them.
- `claude` and `pi` installed and logged in, `hc` on the `PATH` (the Outpost's terminal driver), and `git` with the credentials that clone and
  push `sergey/jidoka` from this machine: the Outpost makes the Worktrees with them, and the Agents push with the remote of the clone. The
  Factory names the Forge by its `https` address, so a machine whose credentials are for ssh sets, in the clone the Outpost makes
  (`<host directory>/repos/<name>`), `git config url.<ssh address>.insteadOf https://git.pve.local/`, or points `JIDOKA_OUTPOST_GIT` at a
  program that does it.
- A work directory (`JIDOKA_OUTPOST_WORK_DIR`) and Host directories outside the repository: an Agent that has no Worktree, the Coordinator, works
  under the directory of its Host, or in the work directory when the Factory names no Host this Outpost has, unrestricted, so a directory inside a
  checkout is a checkout it can change.
- A certificate for the Forge that this machine trusts. The Factory's clients use the machine's certificate store, so a Forge behind a private
  authority works once the machine trusts the authority, and a host with no certificate store reaches no Forge at an `https` address.
- On the Forge (`https://git.pve.local`, Forgejo): an OAuth2 application for the Factory, whose redirect address is
  `http://localhost:8088/api/sign-in/git.pve.local/callback`, and an API token of `sergey/jidoka` that reads and writes its issues and
  repository.
- Issues in the repository. The Roles and the Agent of each are in `.jidoka/roles.toml`: Claude Code triages, plans, develops and merges,
  and Pi reviews.

## The Factory

```sh
export JIDOKA_DB=self/factory.db JIDOKA_BIND=127.0.0.1:47123
export JIDOKA_SECRET_SEED='<32 random bytes as text, kept: it opens every secret>'
export JIDOKA_HTTP=127.0.0.1:8088 JIDOKA_ORIGIN=http://localhost:8088
export JIDOKA_INITIAL_FORGE=https://git.pve.local JIDOKA_INITIAL_USER='<your username on it>'
export JIDOKA_INITIAL_CLIENT_ID='<the application's id>' JIDOKA_INITIAL_CLIENT_SECRET='<its secret>'
target/release/jidoka-factory
```

It says `endpoint id <64 hex digits>` (what the Outpost dials) and `http address`. The four `JIDOKA_INITIAL_` variables are read only while
the Factory has no sign-in Forge: they make `git.pve.local` the Forge a person signs in with, and the user its first admin.

Sign in by opening `http://localhost:8088/api/sign-in/git.pve.local/start`. The answer sets the cookie `__Host-signin`; the calls below send
it. The UI API has no screen yet, so this is `curl` with that cookie (`-H 'cookie: __Host-signin=…'`, and `-H 'content-type:
application/json'` for a body).

The token is made on the Forge, signed in as the user whose repository it is: **Settings > Applications**, **New access token**, a
**Token name** (`jidoka`, say), **Repository and organization access** set to **All (public, private, and limited)** (the repository
is private, so not **Public only**), **repository** and **issue** set to **Read and write** and the rest left at **No access**, then **Generate token**. It is shown
once: copy it then, into the `"token"` below. With no permission set, the Forge makes no token: "You must select at least one
permission to create a token". With **repository** alone it makes one, and the Factory's poll of the issues is refused: the Forge
answers `403` with `token does not have at least one of required scope(s): [read:issue]`, and the Factory, which keeps only the status,
says `not allowed: GET /repos/sergey/jidoka/issues?…` at each poll, in its log and as a Failure of the Forge under
`GET /api/projects/jidoka/failures`. Make another token with both; the same `PUT` gives it to the Project.

Track the repository, with the token, which is sealed at once:

```sh
curl -X PUT localhost:8088/api/projects/jidoka -d '{"forge":"forgejo","url":"https://git.pve.local","repo":"sergey/jidoka","token":"…"}'
```

## The Outpost

```sh
export JIDOKA_OUTPOST_DB=self/outpost.db JIDOKA_OUTPOST_SECRET_SEED='<another seed>'
export JIDOKA_OUTPOST_FACTORY='<the Factory's endpoint id>' JIDOKA_OUTPOST_FACTORY_DIRECT=127.0.0.1:47123
export JIDOKA_OUTPOST_WORK_DIR=self/work JIDOKA_OUTPOST_MCP_BIND=127.0.0.1:47200
export JIDOKA_OUTPOST_HOSTS=mac:2:self/hosts/mac
target/release/jidoka-outpost run
```

It says its own `endpoint id`. Register it, as its owner:

```sh
curl -X PUT localhost:8088/api/outposts/<the Outpost's endpoint id>
```

Within a second the Factory serves it. `JIDOKA_OUTPOST_HOSTS` is `name:slots:directory`: two Workers at once, in directories under `self/hosts/mac`.

## What happens

The Factory polls the repository every minute. An issue it has no record of is registered, and its Triage Worker is a Claude Code in a terminal
of `hc`, which names a Pipeline; the Course goes on through the Steps of `dev` (plan, develop, review, merge), each Worker in a Worktree of
the issue and Role, the reviewer a Pi. What stops for a person is a Message in an Inbox, read with `GET /api/projects/jidoka/inboxes/human/messages` and answered
with `POST /api/messages/{id}/reply`; a Failure of a Worker or a Host is under `GET /api/projects/jidoka/failures`.

## What the first run found

A smoke run on a throwaway Factory, a fake Forge with two issues and the release binaries (2026-11-26) started real Agents, and it worked as
designed: a Claude Code and a Pi were each started in a terminal of `hc` by the Outpost, in a Worktree on the branch of the issue, read their
Brief, called `done` through the Outpost's MCP endpoint, and the Course went on to the next Step (Claude Code triaged issue 1 and planned it;
Pi, as the Triage Role of issue 2, named the Pipeline). What it found that the stand-ins had hidden:

- **The Brief did not say where the issue is**, only its title, so an Agent went looking for its text in the surrounding checkout. An Agent has
  access to the Forge (its own git credentials, and the address), so the Brief now gives the link to the issue and the Agent reads it there.
- **Claude Code asked, in each new folder, whether it is trusted, and waited**, blocking the Worker until a person answered. It keys the trust on
  the root of the git repository, and no flag skips it (`--dangerously-skip-permissions` does not, in a repository), so a Worktree that was a
  clone of its own asked every time. The Worktrees are now git worktrees off one clone per Host, which Claude Code counts as the clone: the
  first Worker of a Project on a Host stops at the dialog once, for `<host directory>/repos/<name>`, and you answer it (`hc attach`) or run
  `claude` once in that directory and trust it. Pi is started with `--approve` and asks nothing; Codex with its Worktree trusted.
- **Each Role has a Worktree of its own**, so a plan that the planner leaves in its own is not seen by the developer: the Role sections now say to
  commit it, `.jidoka/plan.md`, and push the branch.
- **An Agent that had said `done` stayed in its terminal**: the Outpost now closes it a little after.
- **The Agents ask for permission**: they now run unrestricted (Claude Code `--dangerously-skip-permissions`, Codex
  `--dangerously-bypass-approvals-and-sandbox`, Pi `--approve`).

A second run (2026-11-26, the same stand-ins, with git worktrees and `.jidoka/roles.toml` served by the fake Forge) took one issue through every Step with
real Agents: Claude Code triaged, planned, developed and merged, Pi reviewed and approved, and the change was on the main branch of the repository
the Forge holds. The first Worker of a Host stopped at the trust dialog once and no Worker after it did. What it found:

- **A relative Host directory put the Worktree inside the clone**, since git resolves the path against the clone it is run in; the Outpost now
  makes the directory absolute.
- **A Worker that asked the Coordinator and ended its turn never read the answer.** The merger asked, ended its turn, and sat at its prompt until a
  person told it to read its inbox. The Brief now tells a Worker to stay in its turn and read `inbox` until the answer is there.
- **The merge Role said `just ci gate` for a Project that has no justfile**: the smoke served this repository's `.jidoka/roles.toml` for the
  seed repository, and `just` walked up to the justfile of the repository that holds the Worktrees. The Coordinator caught it. For this repository
  the Role is right, and a Project with another gate says so in its own `.jidoka/roles.toml`.

## What has not been run

What ran for real is above, against a fake Forge. Not yet run: a real Forgejo (its sign-in, its listing of issues, the push and the merge), a
change to this repository itself, Codex and `agy` (the Antigravity CLI: the owner runs `agy login` once as the Agents' user, and the checks that [the research](./research/agy-agent.md) lists are still to be made).
