# Research notes

These results apply to the versions tested. The earlier web UI comparisons are retired.

## MCP server conflicts

In a macOS trial on 2026-11-21, all three Agents called two test servers with different names: one configured at launch and one by the repository. The trial used a simulated model. When both servers were named `jidoka`, the results differed:

- **[Claude Code](https://code.claude.com/docs/en/mcp.md) 2.1.330** preferred `--mcp-config`. A Project deny rule could still block tools.
- **[Codex](https://developers.openai.com/codex/mcp.md) 0.167.0** merged individual settings. A conflicting stdio command stopped startup. A disabled server stayed disabled even with `required=true`. This predates the [0.169.0 trust change](https://github.com/openai/codex/releases/tag/rust-v0.169.0).
- **[Pi](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/mcp.md) 1.5.2** silently preferred the repository entry over `pi.registerMcpServer` in the Run's extension.

Check which endpoint answered a tool call. A successful launch alone cannot establish that.

## Agent token counts

On 2026-12-06 a local OpenTelemetry receiver captured JSON records from all three Agents. Each preserved the Worker tag.

- **[Claude Code](https://code.claude.com/docs/en/monitoring-usage) 2.1.318** reported cache reads and writes separately from input. Both logs and metrics reported the same Usage.
- **[Codex](https://learn.chatgpt.com/docs/config-file/config-advanced) 0.167.1** included 16,768 cached tokens in a response's 17,014 input tokens. Adding cache reads again would nearly double the count. Some counts arrived as strings.
- **Pi 1.7.0** with `@howarewoo/pi-subagents` 0.5.0 reported a foreground subagent's call on `delegation:registry`, outside the parent's `message_end` events. `pi-otel` 0.3.0 missed 1,915 input and 5 output tokens. [Jidoka's extension](../adr/agents.md#adr-0014) counted all three calls. Background and nested calls were not tested.

## mise locks

[Version 2026.11.12](https://github.com/jdx/mise/releases/tag/v2026.11.12) on macOS ARM64 locked assets for Claude Code, Codex and Pi. All five sampled [checksums](https://mise.jdx.dev/dev-tools/mise-lock.html#checksums) matched GitHub's asset digests. The first lock trusted `mise-versions`, not a vendor signature.

The lock checked downloads, not which binary ran. In a noninteractive trial, `mise x` [trusted the Worktree](https://mise.jdx.dev/security.html#implicit-trust), ran scripts and chose a local `bin/pi`. Safe mode blocked scripts but still let the Worktree select Pi 1.5.2 instead of 1.6.0. With automatic installation disabled, a missing ripgrep version fell back to `PATH`.

That distinction explains why the Outpost launches [pinned Agents by absolute path](../work/tools.md).

## Git isolation

Sharing a repository across two users was unsafe even when the Agents' user could write only to `objects/` and `refs/`. On Debian 13 with Git 2.47.3 in December 2026, a symlink in `refs/heads` made the Outpost's next fetch write outside the repository as the Outpost's user. Disabling hooks did not prevent it.

With a separate [Clone and Mirror](../work/sessions.md#the-clone-and-the-mirror), bundles transferred commits through `sudo`. Importing only the issue branch left `main` untouched even when the bundle contained a replacement. Hooks and filters in the Clone ran only as the Agents' user.

`git bundle verify` accepted a 200 MB bundle cut short at 64 MB. Import failed with `early EOF` and left no ref. This is why [ADR 0017](../adr/forges.md#adr-0017) requires a successful import.

On a forced checkout, libgit2 1.9.7 wrote through a Worktree symlink. Its safe checkout refused. The Git program replaced the symlink instead.

## Forge polling

The November 2026 comparison found two pitfalls for [polling](../adr/forges.md#adr-0008): ordering and rate limits.

On GitHub, Forgejo and Gitea, the issues endpoint includes pull requests and accepts `since`. The pulls endpoint lacks that filter. Asking only for open items misses closures. GitLab has separate issue and [merge request](https://gitlab.com/gitlab-org/gitlab/-/blob/master/doc/api/merge_requests.md) lists with `updated_after`.

[Forgejo’s API](https://codeberg.org/swagger.v1.json) offered sorting by update time. [Gitea’s handler](https://github.com/go-gitea/gitea/blob/c64dba88bd3ec2a8b6bbe4bd6b5a7064faaf2373/routers/api/v1/repo/issue.go) sorted by creation time, newest first. An old issue edited moments ago could appear on the last page. Reading only the first page before advancing the cursor could lose that edit.

[GitHub](https://docs.github.com/rest/using-the-rest-api/best-practices-for-using-the-rest-api) exempts authenticated `304 Not Modified` responses from its primary rate limit. An anonymous conditional request to GitLab.com returned `304` but reduced the remaining allowance from 497 to 496. Codeberg's issue list returned no `ETag`. Self-hosted instances may differ.

## Sign-in

On 2026-11-23, GitLab.com, Codeberg and Gitea.com advertised OpenID Connect and PKCE with `S256`. [OIDC](https://openid.net/specs/openid-connect-core-1_0.html) identifies a User by issuer and subject together. A username can change hands.

GitHub's [OAuth discovery document](https://github.com/github/docs/blob/main/content/apps/github-authentication-discovery-endpoints.md) was for MCP clients. GitHub did not issue ID tokens for users. Its account id comes from `GET /user`. These checks covered discovery, not end-to-end sign-in.

A Forge redirect back to the Factory is a cross-site navigation. A [`SameSite=Strict` cookie](https://github.com/mdn/content/blob/main/files/en-us/web/http/reference/headers/set-cookie/index.md) will not accompany it. The study proposed a separate, short-lived `Lax` cookie for the return `GET`, so the ordinary Sign-in cookie could remain strict.

[WebAuthn](https://www.w3.org/TR/webauthn-3/) requires a fresh random challenge. To bind a passkey tap to a [Manager request](../access/managers.md#consent-and-passkey-approval), store the request alongside that challenge and consume them together. The request itself cannot replace the randomness.
