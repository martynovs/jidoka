# People authenticate with passkeys after a first Forge sign-in, and the Factory approves each Manager authorization

A User signs in with a Forge account (OIDC on GitLab, Forgejo and Gitea, OAuth on GitHub) only once: the first page after it registers a passkey, a User may register several, and the Forge sign-in is closed to a User who has one. Every later sign-in uses a passkey. A Factory admin, or the person who runs the deployment with a command of the Factory program, drops a User's passkeys to open the Forge sign-in again. A Manager on the owner's machine authenticates to the MCP endpoint of an Outpost that runs there too, which runs no Agents and offers no Hosts, with MCP OAuth against the Outpost's local authorization server, which approves nothing itself: it sends the owner's browser to a consent page in the Factory UI, where the owner approves the shown Outpost, Projects and duration with a passkey ceremony bound to that request in the Factory's store. The Factory verifies it and issues a short-lived token bound to that request and to the Outpost, which the Outpost relays with every Manager call and the Factory verifies on each one; the Outpost cannot mint it. So an Outpost, which runs on a machine in another trust domain, cannot obtain a Manager authorization as its owner without the owner's passkey tap, and neither can another local program, an Agent included. What it can do is start a request and rely on the owner to approve it, and use a token it sees while it lives; the owner's tap confirms what the page shows, so the consent page is the control.

## Considered Options

- **A passkey on the Outpost's own page.** The credential is bound to `localhost` and not to the Factory, needs a one-time code per Outpost to enrol its passkey, and the tap approves nothing the person can read. It was rejected for the consent screen, and because a passkey bound to the Factory's origin is registered once and serves all of a User's Outposts.
- **OAuth with the Factory as the authorization server.** It gives the same consent screen but exposes authorize, token, client registration and key-set endpoints on the UI API to every Manager machine, against the aim of a minimal public surface. The Manager reaches the Factory through an Outpost on its own machine instead, which keeps that surface unchanged.
- **A signed-in Forge login alone approves.** A takeover of a Forge account would approve Managers, and an approval click in an already signed-in browser can be habitual.
- **The Outpost asserts its owner, within a cap.** A compromised Outpost would act as its owner without anyone's approval.

## Consequences

The Forge account stays the root of trust at the first sign-in and at every recovery: whoever controls it then can register a passkey, which is accepted. Every Manager authorization is a trip to the Factory UI with one tap, and a token lasts the duration its page showed, so a new one needs a new tap. The Factory needs the passkey enrolment and verification in `auth`, and two first sign-in paths there (OIDC and GitHub's OAuth). Whether Claude Code, Codex and Pi complete MCP OAuth against an Outpost's local authorization server whose approval is a redirect to another origin has to be tested before building ([architecture](../architecture.md#not-decided-yet)).

## Revisit when

A client cannot complete that OAuth flow, or passkeys cannot be relied on in the Users' browsers.
