# Building and publishing the handbook

Set up the [mise tools](./development/environment.md#set-up-the-checkout) first. You don't need a running Factory or access to wrq to work on the handbook.

## Build and preview

From the repository root, build `tmp/mdbook/` and check local links, section anchors and decision cards:

```sh
mise exec -- just mdbook
```

To build and serve the result at <http://127.0.0.1:3000/>, run this instead. Append a port number to use a different port.

```sh
mise exec -- just mdbook-serve
```

After editing, rerun the build in another terminal and refresh the browser. Use the HTTP preview rather than opening the files directly: the C4 and API viewers load scripts and data from the site.

## Where to make changes

- **Chapters:** edit the Markdown in `mdbook/` and add pages to `mdbook/SUMMARY.md`. The sidebar shows two levels. If a chapter has child pages, link to them from its introduction and put section headings in the children. The build rejects parents that mix both.
- **Terms:** edit the [Glossary](./glossary.md) directly. Keep each term under its own heading so readers can link to it.
- **Background:** [record each decision](./development/architecture.md#record-a-decision) on its topic page. Keep [Research notes](./research/README.md) on one page, with a second-level heading for each study.
- **API reference:** edit the [TypeSpec contracts or viewer overlays](./development/api.md#check-the-published-reference). The build replaces the generated files.

When moving a page or section, update its incoming links and add a redirect for published URLs in `mdbook/book.toml`. Open the old address in the preview to check where it lands.

## Publishing

Every push to `main` builds and publishes the [handbook, C4 views and API reference](https://martynovs.github.io/jidoka/). A rerun only deploys if its commit is still the tip of `main`. To republish the latest commit, run **Handbook** manually on `main` in GitHub Actions.

Pull requests build the site without publishing it when they change a path listed under `pull_request` in `.github/workflows/pages.yml`. Add new build inputs to that list.
