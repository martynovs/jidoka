# The Pipeline of an issue lives in the Factory; labels on the Forge are output only

The Factory records an issue's Pipeline, its Steps and its final state in its own database and writes a configured set of labels on the Forge to show them. It never acts on a label, only on its own state, so editing labels on the Forge does not change a Pipeline; only a User in the UI or a Manager does. An issue the Factory has no record of is triaged by an Agent in the Triage Role, which reads the issue and its labels and decides, because the Factory hardcodes no such decision.

## Considered Options

Treating the Forge's labels as the source of truth, and reconciling the Factory's state with them, matches what people see on the Forge and needs no Factory database for this. It was rejected because the Pipeline is the Factory's own concept, labels are informational, and a person editing a label would silently change what runs on an issue.
