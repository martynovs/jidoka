# Forge writes that cannot repeat are recorded and reconciled before they are sent

A write to a Forge that is not safe to repeat (creating an issue, a comment or a merge request, and merging) is recorded as an intent in the transaction that decides it, with a short id of its own, such as `ji:D34F2C`. The issue, comment or merge request it creates shows that id in plain sight, at the end of its text or wherever reads better, so that it is easy to search for and does not clash with other text. The intent also records where the object goes (the repository for an issue, the issue or merge request for a comment, the branch for a merge request) and when it was decided. Before sending, the Factory lists what the account of the Project's token wrote there since that time and looks for the id in the text, or, for a merge request, looks for the open one from that branch, since a branch has one: it sends only when nothing is there, and after an outcome it cannot know, such as a lost reply, it looks again before sending anything. A merge carries no text, and is recognised by the state of its merge request. A write that is safe to repeat, such as setting the Factory's labels or closing an issue, stays level-triggered: the Factory writes again what its state says, as it does now.

## Considered Options

Accepting duplicates and removing them by hand needs nothing, but a lost reply then means a second issue or comment that people see. Recording every write, labels and closing included, would cover what already repeats safely and add a record for each poll's writes. A hidden marker in each object the Factory makes, which afactory's adapters search for ([research](../research/afactory.md)), was refused: a visible id needs no hiding and a person can search for it too. Matching by author, time and identical text needs no id at all, but cannot tell two identical comments apart. Searching the Forge for the id was refused: GitHub's issue search allows 30 requests a minute, may answer with incomplete results and does not document its lag, searching GitLab's comments needs a paid tier, and Forgejo's and Gitea's search goes through an indexer that probably runs behind the writes ([research](../research/forge-writes-through-factory.md)); the lists read current data on every Forge and tier. The rule follows [ADR 0009](./0009-commands-are-recorded-and-claimed-before-any-effect.md), which records a Command before any effect.

## Consequences

The `forge` port must list the issues of a repository, the comments of an issue or merge request, and the open merge request of a branch, by author and since a time, on every Forge kind it supports, and the ids must not repeat within a Project. A look costs one list call, and more pages on a long thread. The form of the id is free, since nothing parses it.

## Revisit when

A Forge cannot list by author and time, or a write turns up that is neither safe to repeat nor able to show one.
