# Development environment and mise

Start at the repository root with [mise](https://mise.jdx.dev/). It installs the handbook tools and the wrq client. Only the Rust and model workflows need a connection to the project's queue.

## Set up the checkout

Review `mise.toml`, then trust this checkout and install the pinned tools:

```sh
mise trust
mise install
mise exec -- just --list
```

The examples in this guide use `just` directly. If mise isn't active in your shell, prefix each
command with `mise exec --`. For example, to build the [handbook](../handbook.md):

```sh
mise exec -- just mdbook
```

`mise.toml` selects just, wrq, mdBook, jq, yq, Bun, Node.js, LikeC4 and anchr. If a command runs
the wrong binary, check which executable mise selects from the repository root:

```sh
mise which just
mise which bun
```

When changing a pin, use `mise use` and include the corresponding changes to `mise.lock` and
any dependency locks under `.mise/locks/`.

## Connect to wrq

The Rust build image has its own toolchain. Ask the queue maintainer for the coordinator URL. Installing the client does not configure a destination or sign you in.

Check your client version and current destination:

```sh
wrq version
wrq config show
```

For a new HTTP connection, replace the example URL with the coordinator URL. This changes
the client's global configuration:

```sh
wrq config set url https://wrq.example.com
```

If the coordinator requires authentication, sign in after setting the URL:

```sh
wrq login
```

Check the connection and list the available wrq jobs:

```sh
wrq status
just --list ci
```

Then [run a focused check](./testing.md). Don't run Cargo or the CI image's Rust recipes
on your workstation.

## Choose where to start

- Changing behavior? Find the [crate that owns it](./crates.md), then check the [model and replay](./models.md) for the rule you're changing.
- Changing a message or endpoint? Start with the [TypeSpec source](./api.md).
- Changing a boundary or a decision? Update the [C4 views and requirement links](./architecture.md).

The tools an Outpost installs for a Project are a separate concern. See [Project tools](../work/tools.md).
