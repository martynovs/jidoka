# Architecture decision records

These records describe what Jidoka requires and why. For what runs today, see [Architecture](../architecture.md).

- [Factory and Outposts](outposts.md): where Agents run, how Outposts enrol and when they can act on a Command.
- [Pipelines and recovery](pipelines.md): what advances a Pipeline, how state survives a crash and how replay checks the rules.
- [Forge integration](forges.md): who polls, writes to the API and pushes branches.
- [Access and secrets](access.md): who grants Access, approves Managers and protects credentials.
- [Agent environment](agents.md): how Outposts install tools, measure Usage and collect Sessions.

Each [anchr](https://github.com/martynovs/anchr) requirement card names the [C4 elements](../c4/)
that own the decision and links to supporting evidence. **Recorded** marks a declaration, not a passing test.
**Not evaluated** means this build has no test result.
