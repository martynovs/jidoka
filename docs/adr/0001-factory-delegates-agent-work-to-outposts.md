# The Factory delegates running Agents to Outposts

The Factory runs no Agent and does no work on a Host. Outposts, run by Users, connect out to it and do the work on the Hosts they provide, through existing terminal drivers (`hc`, Rex, Orca); the machines they run on hold the Forge keys, which the Outpost alone holds and uses to push for its Agents ([ADR 0017](./0017-the-outpost-holds-the-forge-keys-and-pushes-for-its-agents.md)), and its Agents run as another user of that machine, as [access](../access.md) says. The Factory tracks and syncs each Project on its Forge with the token the adopter supplied for it.

## Considered Options

A Factory that drives terminals itself would be simpler to deploy, but it becomes one place that holds the credentials of every machine and must reach all of them. Delegating keeps credentials on the machines that use them and lets a Host sit behind a firewall, since the Outpost connects out.
