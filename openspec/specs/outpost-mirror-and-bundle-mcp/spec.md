# outpost-mirror-and-bundle-mcp Specification

## Purpose

Start and maintain Workers on private Projects without giving Agents Forge access or risking the loss of local work during restart, migration or retirement.

## Requirements

### Requirement: Forge keys belong to one Outpost and one Project
An eligible Outpost SHALL hold the private half of a distinct Forge key for each Project it serves. The Factory SHALL register only the public half on that Project's repository and revoke it when the Outpost is no longer routed there. The Mirror SHALL connect only to the Forge identity confirmed for the Project, without falling back to ambient credentials.

#### Scenario: An eligible Outpost is enrolled for a private Project
- **WHEN** the Project has confirmed Forge host keys and its Forge credential can manage deploy keys
- **THEN** the Factory registers the Outpost's public key for that repository, the Mirror can fetch and push, and neither the Factory nor an Agent receives the private key

#### Scenario: Routing is withdrawn while the Outpost is disconnected
- **WHEN** the Outpost is unregistered or its owner loses write Access to the Project
- **THEN** the Factory stops routing that Project to the Outpost and reconciles removal of its Forge key without needing the Outpost to reconnect

#### Scenario: The host key does not match or Forge key registration fails
- **WHEN** the Outpost cannot authenticate the configured Forge or the Factory cannot register the required key
- **THEN** the Factory exposes the appropriate Failure and does not start a new Worker by another Git path

### Requirement: Worker startup imports Forge history only from the Mirror
For a Worker on a Project, the Outpost SHALL prepare its Worktree from a bundle-backed Clone under the Agents' OS user. The Mirror SHALL be the only component that fetches from the Forge. The Clone SHALL have no Git remote and the Agent SHALL start under the Agents' user without the Outpost's credentials or secret environment.

#### Scenario: First Worker starts on a private Project
- **WHEN** a private Project is served by an eligible Outpost and the Agents' user has no Forge credentials
- **THEN** the Worker starts from the published issue branch, or from the Forge's actual default branch when the issue branch does not exist, with no configured Git remote in the Clone

#### Scenario: Startup cannot establish the branch or separate the users
- **WHEN** a new or explicitly fresh Worktree cannot obtain authoritative branch data from the Mirror, or the terminal driver cannot start as the Agents' user
- **THEN** the Outpost refuses startup with an actionable Failure rather than using the Clone's cached history or the Outpost's OS identity

### Requirement: Restart and Clone migration preserve local work
The Outpost SHALL reuse a Worker's existing Worktree and Session on restart, fast-forward only when safe, and leave dirty or divergent work intact. An explicitly fresh Worktree SHALL be made alongside the old one. A legacy Clone SHALL be converted without deleting its Worktrees, their local branches, Leftovers or Session references.

#### Scenario: Worker restarts while the Forge is unreachable
- **WHEN** an existing, already-isolated Worktree cannot refresh from the Mirror during an ordinary restart
- **THEN** the Worker can resume from that Worktree and its Session without resetting local work; the refresh Failure is reported

#### Scenario: The legacy Clone has an active Worktree
- **WHEN** migration finds a legacy Clone sharing local configuration with an active terminal
- **THEN** it waits for that Clone to be inactive, reports what is needed, and does not start a new Worker using the legacy Git path

### Requirement: Bundle exchange uses the Worker's binding
`sync`, `push` and automatic push on `done` SHALL use the same Mirror and Worktree binding established at launch. `sync` SHALL import Forge refs without resetting the Worktree. `push` SHALL accept bounded, verified bundle data for the current Worker's issue branch only and SHALL refuse a stale lease or unauthorized binding without changing the Forge branch.

#### Scenario: Another writer advances the branch before push
- **WHEN** a current Worker pushes after the Forge moved past the tip on which its lease depends
- **THEN** the Outpost refuses the push and directs the Worker to `sync`; `done` does not report a successful push for that head

#### Scenario: A Worker calls done without further commits
- **WHEN** its Worktree head already matches the published branch
- **THEN** automatic push succeeds without a new Forge write and records the published head on `done`

### Requirement: Retirement uses the Mirror's default branch
Retirement and the periodic sweep SHALL compare the Worktree against the verified Forge default branch obtained through the Mirror. The Outpost SHALL retain the Worktree if the comparison is unavailable, the Worktree is active or bound, or it has Leftovers. It SHALL NOT contact the Forge from the Agent's Clone to decide whether to remove it.

#### Scenario: The Forge squash-merges a branch and deletes it
- **WHEN** the Mirror confirms equivalent content on the default branch and the inactive Worktree has no uncommitted changes or untracked work
- **THEN** the Outpost can retire the Worktree and its local branch without relying on `origin/HEAD`

#### Scenario: The Mirror cannot refresh during cleanup
- **WHEN** the Outpost cannot establish current default-branch history or cannot establish that the Worktree is inactive
- **THEN** it preserves the Worktree and its local branch for a later pass
