# Users and Projects

## Invitations and first sign-in

A User first signs in with an account on a Forge configured for sign-in (GitHub, GitLab, Forgejo or Gitea). The Factory need not offer sign-in through every Forge it tracks. Only people invited to the Factory may sign in. An invitation names a Forge and a username on it, and expires; at the person's first sign-in the Factory binds it to the account's immutable id (the OIDC subject or the numeric id) and ignores the username afterwards.

That sign-in proves control of the named account at that moment and nothing more: whoever holds the username then becomes the User, so an invitation for a name that has since been freed or renamed can be taken, and the expiry only narrows that window. A Factory admin named in the deployment configuration is named the same way, and stops being one when the entry is removed.

### Passkeys and recovery

The first page after Forge sign-in asks the User to register a passkey. Once a User has one, Forge sign-in closes for that User. Every later sign-in and every Manager approval uses a passkey. A User may register several.

A Factory admin who drops a User's passkeys opens it again for that User, who then registers a new one; until they do, whoever controls that Forge account can register one instead, which is accepted because the Forge account is the root of trust at the first sign-in and at every recovery. Dropping a User's passkeys also ends their live sign-ins and Manager tokens.

When no admin can do it, such as a lone admin who lost every passkey, the person who runs the deployment runs a command of the Factory program that drops them the same way; the command has no sign-in of its own, since whoever can run it already controls the database. Either way the Factory records the drop as an Event.

### Factory admins

Factory admins are named in the Factory's deployment configuration, are Users without needing an invitation, and are the ones who invite. A Factory admin has read Access to every Project, and any further Access only by being granted it like any other User.

## Adopting a Project

Rights on a Forge are shown by a token, never by OIDC. A User adopts a Project by supplying a Forge token with admin rights on its repository (Forge admin rights, not Access).

Where that token cannot read what the Factory needs, on GitHub the check runs, the Project is also adopted through a GitHub App installed on its repository ([ADR 0017](../adr/forges.md#adr-0017)): a Factory admin sets the App's id and private key once, as a secret sealed as the token is ([ADR 0010](../adr/access.md#adr-0010)), and the adopter names the installation on the repository; the Factory refuses an installation that does not hold that repository, and mints each token for that repository alone.

That token can later be replaced with a less privileged one, though the Factory then cannot register deploy keys or set branch rules, which is a Failure of the Forge for the Project.

### Project Access

The adopter gets admin Access to the Project; only a User with admin Access adds invited Users to the Project and grants them Access. The Forge does not decide a User's Access after adoption.

Read Access covers the Project and its human Inbox. It also covers Run text in the [planned Telemetry store](../events/usage.md#telemetry), where an Agent would need a tool granted to its Role and could read only its own Project's data. Answering a Handoff or an Escalation needs write or admin Access. A Manager has exactly the Access of its User. Only the Outpost's owner and Factory admins can read and act on the Outpost's Inbox.
