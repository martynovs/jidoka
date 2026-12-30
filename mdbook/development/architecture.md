# Architecture diagrams and anchr

[Architecture](../architecture.md) describes the running system. [Decision records](../adr/README.md) explain why its boundaries exist. When a change moves responsibility between the Factory and an Outpost, update both the description and the links that let a reader check the decision.

## Change a C4 view

Edit `architecture/jidoka.c4`. Change the element that owns the behavior, the direction and description of its relationships, and the views that should show them.

```sh
just architecture
just architecture ui
```

The first command validates the model. The second opens the LikeC4 editor for live preview. Follow a changed call from its initiator to its recipient. For example, the Factory decides what work is due, but the Outpost initiates the [Link call](../c4/#/view/networking/).

The handbook links directly to the [C4 viewer](../c4/). Keep view IDs stable or update the corresponding links in `mdbook/architecture.md`. After [building the handbook](../handbook.md), open each affected link: checking that the viewer exists doesn't check which view it opens.

## Record a decision

1. Choose a [topic](../adr/README.md) and add a second-level heading that states the decision.
2. Put one requirement marker immediately below the heading. Use `adr-` followed by the next unused four-digit number across all topics. Keep that ID when moving a decision. Below the marker, explain the rule, alternatives, consequences and when to revisit it.
3. Add the ID to the owning C4 element's `requirements` metadata. Preserve any other IDs on that element.
4. Place `// r[verify adr-0009]` with the appropriate ID above the test, invariant or Link declaration that checks or describes the rule. `anchr.toml` defines which files and test attributes are scanned.

For example, [ADR 0009](../adr/outposts.md#adr-0009) uses this Markdown marker:

```md
#### `adr-0009`
```

Its owners include the Outpost's Worker lifecycle component. The Link's `claim` operation records the contract, the `NoGrantOfVoided` invariant checks a model property, and a Rust test checks that a voided Command starts nothing.

## Verify the links

Check the references without building the site:

```sh
just anchr-check
```

To also check that each decision renders one card with the expected ID, build the handbook:

```sh
just mdbook
```

Open the card and inspect its owners and linked source locations.

A link is not a test result. **Recorded** marks a declaration. **Not evaluated** means no result was supplied for the test. Run the relevant [Rust checks](./testing.md) or [model checks](./models.md) before relying on the behavior.
