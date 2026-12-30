# Access and secrets

## Access is granted inside the Factory, not derived from the Forge

#### `adr-0002`

At [adoption](../access/users.md#adopting-a-project), a User proves repository admin rights with a Forge token, never through OIDC. The adopter becomes the Project's first admin. Only Project admins add invited Users and grant read, write or admin Access.

Deriving Access from the Forge would spare admins a second set of grants. But the adopter may lose Forge admin rights or replace the token with a less privileged one, and a User may need to read a Project without rights on its repository. Separate grants also let the Factory track Forges it does not offer for sign-in. Revisit if a deployment must withdraw Access automatically when repository rights change.

## People authenticate with passkeys after a first Forge sign-in, and the Factory approves each Manager authorization

#### `adr-0012`

First sign-in uses GitHub OAuth or OIDC on GitLab, Forgejo or Gitea. Whoever controls the Forge account then or at [recovery](../access/users.md#passkeys-and-recovery) can register a passkey. Once registered, a passkey is required for later sign-ins. A Forge account takeover alone can no longer approve a Manager.

The Manager's local Outpost handles MCP OAuth and redirects the browser to the Factory. Each [Manager Authorization](../access/managers.md) requires the owner's fresh passkey tap for the displayed Outpost, Projects and duration. A passkey at the Factory's origin works across Outposts without separate enrolment on `localhost`. Hosting OAuth at the Factory instead would expose additional public endpoints.

Only the Factory issues the short-lived token and [checks Manager calls](../access/managers.md#checking-manager-calls). Trusting an Outpost's word about its owner would let a compromised Outpost approve itself. Revisit if clients cannot follow the redirect or browsers cannot reliably support passkeys.

## Secrets are envelope-encrypted, with the key from a secret manager or a seed in the environment

#### `adr-0010`

The Factory encrypts each stored secret with a separate data key. It encrypts those keys with a key kept outside the database, supplied by a secret manager or derived from a seed in the environment. The Factory decrypts secrets only in memory and never logs or returns them. The API allows [Forge token](../access/forge.md) replacement and shows only the last four characters.

Plaintext would expose every Project's token in a leaked backup. Storing only references would require an external secret manager even for a local SQLite deployment. Envelope encryption works on both SQLite and Postgres, and rotating the outer key requires re-encrypting only the data keys. Revisit if a deployment requires the Factory never to hold secrets at all.
