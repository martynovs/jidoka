# The Factory delegates running Agents to Outposts

The Factory runs no Agent and does no work on a Host. Outposts, run by Users, connect out to it and do the work on the Hosts they provide, through existing terminal drivers (Orca, herdr, Rex); the machines they run on hold git and Forge credentials, as the User's or the Outpost's own, and whether their Agents have separate accounts is the Outpost's configuration. The Factory tracks and syncs each Project on its Forge with the token the adopter supplied for it.

## Considered Options

A Factory that drives terminals itself would be simpler to deploy, but it becomes one place that holds the credentials of every machine and must reach all of them. Delegating keeps credentials on the machines that use them and lets a Host sit behind a firewall, since the Outpost connects out.
