# The Outpost on the machine of its Agents: what was run

Run 2026-12-04 and 2026-12-05 by hand, on one Linux machine (Debian 13, x86_64, git 2.47.3) reached from a macOS laptop; a second OS user and a shared group were made for the tests and removed. This is a record of what was observed, not a decision: the decisions are in [ADR 0017](../adr/0017-the-outpost-holds-the-forge-keys-and-pushes-for-its-agents.md), [access](../access.md) and [work](../work.md). Terms are in [`CONTEXT.md`](../../CONTEXT.md).

## Drivers

From a process started on the machine, `hc`, Rex and Orca each made a terminal that the laptop saw: `hc` as `machine/tN` (added with `hc machine add`), Rex as a host (`rex hosts add LABEL ssh://target`) with `rex -S LABEL`, and Orca only in the runtime the laptop was paired to, which was not the runtime the machine's own `orca` reached by default. A plain `ssh` command has no `~/.local/bin` on its `PATH`, so the Agents were found only through a login shell. Rex needs a session before `rex run` (`rex new LABEL -- bash`); a session whose command ends at once is gone.

The herdr GUI is a client of `hc`'s core, not of herdr's own terminal server: it keeps its spaces in a document `herdr-app` in the core of each machine (`doc.get` and `doc.set` against the version `doc.get` gave: spaces, tabs, and the terminal of each pane) and finds a terminal by the labels `herdr.space`, `herdr.tab` and `herdr.seen` on it. A terminal made with `hc run` appeared in the GUI once it had those labels and a space naming it in that document, written from a process on the machine itself or through `hc connect`. A person closing a space in the GUI ended its terminal. The format is the GUI's own, not a documented interface.

## The git library

libgit2 1.9.7 (the `git2` crate, SSH and HTTPS) as one user: it made a linked worktree of a clone, committed in it, pushed a branch to a bare repository, and refused a push over a rewrite; a forced refspec after comparing the head the remote advertises with the one last seen stood in for a lease. A repository's `pre-push`, `pre-commit`, `post-checkout`, `post-commit` and `reference-transaction` hooks, `core.fsmonitor`, `core.sshCommand`, `credential.helper` and `core.hooksPath` were set and none ran. A safe checkout refused to write through a symlink planted in the worktree, but a forced checkout, and a forced checkout of the index, wrote a file through it outside the worktree.

The `git` program, run with an empty environment, no system or global configuration and `-c core.hooksPath=/dev/null -c core.fsmonitor=false`, did the same and more: worktree, push, a refused push over a rewrite, and its own `--force-with-lease=<ref>:<expected>`, which refused a stale value; with the flags none of the planted hooks or `fsmonitor` ran, where the same commands without them ran six hooks and `fsmonitor`; and it did not write through the planted symlink in a safe checkout, a forced checkout, `reset --hard` or `merge --ff-only`, since it replaces the symlink.

gitoxide (`gix` 0.91.0) was not run. Its status page lists push, and the send-pack side, as not done, a way to handle `safe.directory` as not done, and its `ssh://` runs the system `ssh`; creating linked worktrees is done. Its issue for push was closed as not planned on 2026-07-22 and moved to a discussion. One maintainer wrote about 75% of its commits. `jj-lib` builds on gitoxide and a `git` subprocess and was not run.

## Ownership and the Forge key

As a second user, in a repository of the first: the program refused it as dubious ownership, in a linked worktree too; `-c safe.directory=<path>` on the command line opened it; a `safe.directory = *` written into the repository's own configuration was ignored; with the override, the hooks and `fsmonitor` that the repository set ran none for `status` and `log`; a write into it failed without a group that could write.

A key restricted in `authorized_keys` to `restrict,command="git-shell -c ..."` could clone, fetch and push over `ssh://` on localhost and ran nothing else (`ls` was refused as "unrecognized command"). With `GIT_SSH_COMMAND` set, and with `-c core.sshCommand` overridden, a `core.sshCommand` and a `credential.helper` that the repository set did not run; without the override the `core.sshCommand` did. An `https://` remote with a credential helper was not run.

## Reaching the Agents' user, and the bundle path

The driver's socket is under `/run/user/<uid>`, mode 0700, so another user cannot reach it. The second user reached the driver of the first with `ssh` to it on localhost with a key authorized for it, and with `sudo -n -u <user> -H` through a `sudoers` line (`ALL=(user) NOPASSWD: ALL` for the second user alone), with `XDG_RUNTIME_DIR=/run/user/<uid>` set: `hc` started and listed terminals, Rex made, captured and ended a session, and Orca made a terminal in its runtime.

The bundle path, run with `ssh` and then again with `sudo`, with the same results, against a clone with hooks, `core.fsmonitor`, `core.sshCommand`, `credential.helper`, a `filter` with `.gitattributes`, an `ext::` remote URL and a symlink planted: the Outpost's user streamed a bundle of its mirror into the Agents' user's area and that user made a clone and a Worktree from it; the Outpost ran `git bundle create` of the issue branch as the Agents' user, read it from standard output, verified it, imported it by an explicit refspec and pushed from the mirror, and the Agent's commit arrived; a bundle that also carried a rewritten `main` and another ref moved neither; a sync bundle made against the tip the clone reported was taken in under `refs/forge/`; every planted hook, filter and `fsmonitor` ran as the Agents' user and none as the Outpost's; the `ext::` URL never ran; nothing was written through the symlink. `GIT_ALLOW_PROTOCOL=ssh` alone blocked the import of a bundle file ("transport 'file' not allowed"). A 200 MB bundle came through the `sudo` pipe in 4 s and imported with `fsckObjects` in 1 s; reading standard output with a bound cut it at the bound (64 MB); `git bundle verify` passed the truncated bundle, and the import failed on it with "early EOF" and left no ref.

## A shared repository instead of bundles

A bare repository owned by the Outpost's user, shared by a group, to which the Agents' user pushes with its own `git`, was run in two layouts against the same hostile user. Group-writable throughout, the Agents' user replaced its configuration, planted a hook, an alternates file and a symlink in its refs, and wrote any ref. With only `objects/` and `refs/` group-writable, it could still plant a symlink in `refs/heads` and write any ref. In both, the Outpost's own fetch then wrote a file in the Outpost's own directory through that symlink; the hardened `git` ran none of the planted commands.

## Not run

An Outpost connecting to a Factory (none was running); an `https://` remote with a credential helper; a bundle over a slow disk; a Rex or Orca session shown to a person across users.
