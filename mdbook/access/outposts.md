# Outposts and Hosts

## Outpost registration

An Outpost does not sign in. A signed-in User registers its endpoint id and becomes its owner in one of two ways:

- Enter the id in the UI.
- Make a one-time enrolment code in the UI and give it to the Outpost, which registers itself under that User ([ADR 0019](../adr/outposts.md#adr-0019)).

The Factory accepts a connection only from a registered endpoint id, except one that presents an enrolment code and nothing else, and removing the registration, in the UI by the owner or a Factory admin, ends the Outpost's access. The Factory has no endpoint reachable by Outposts other than this link ([ADR 0005](../adr/outposts.md#adr-0005)).

### Routing work

An Outpost may list any Project; the Factory routes to it only the Projects its owner has write or admin Access to. If the owner loses that Access, the Factory routes no new work for the Project to the Outpost; Workers already running are not interrupted.

### Recovery and upgrades

An Outpost that lost its database stops when the Factory holds Events its store does not have. A Factory admin can [re-register it through the UI API](../api.md#ui-api) to give its Event stream a new identity. The old Events stay as history.

The Factory accepts `done` only from the Outpost it recorded for that Worker. When upgrading, replace Workers whose claims have no recorded Outpost. Restarting an upgraded Outpost also withholds `push` and `sync` from Agents whose earlier launches did not record their publish permission; start a replacement if they still need to publish.

## Isolation on a Host

An Outpost offers a share of its machine as a Host. A [terminal driver](../self-hosting/outpost.md) runs Agents there without a container or VM.

The Outpost runs as a user of its own, and the driver, the terminals, the Worktrees and the Agents run as another, so that an Agent cannot read what the Outpost holds there: its link key, its secret seed, its database and the Forge keys, which are readable by the Outpost's user only.

The driver's socket is private to the Agents' user. A `sudoers` rule lets the Outpost's user reach it as that user. A stolen Link key grants only what the Factory allows that endpoint to do ([ADR 0009](../adr/outposts.md#adr-0009)).
