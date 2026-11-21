# The web UI stack

Researched 2026-11-21 from the projects' own repositories, docs, npm metadata and a measured spike. Claims carry a URL or a local log under `tmp/ui-stack-spike/`. "Inference" marks my reasoning; "unverified" marks what I could not confirm.

## Summary

**Recommendation (inference).** Keep React 19, Vite, TanStack Router and Query, `openapi-typescript` and `openapi-fetch`, and drop Mantine for **plain CSS written to the Modern Web Guidance rules**: a small set of our own primitives (about ten: button, chip filter, list row, tab bar, sheet/dialog, field, badge, table-to-cards) built on native `<dialog>`, `popover`, invoker commands, container queries, `:has()` and view transitions, with the Modern Web Guidance skill installed so agents write the platform way. This is the smallest footprint (about 93 kB brotli for JS and CSS together, against 159 kB for Mantine, 128 kB for shadcn/ui and 326 kB for Astryx in the same tiny page) and the smallest dependency set.

**Astryx is not the pick today.** It is the most agent-oriented design system I found (a CLI that answers component questions, a generated `AGENTS.md` block, an MCP server, a Claude Code plugin) but it is `0.7.17`, "Currently in Beta", breaks at every minor, and cost +232 kB brotli over the floor in the spike. **Mantine's own docs show it is agent-ready** (`llms.txt`, an MCP server, skills), so "not agent friendly" is not supported by what it ships; the one friction I measured is typing (below).

**Conditions that flip it:**

| If | Then |
|---|---|
| The UI needs many hard widgets (combobox, date range picker, data grid, command palette) sooner than we can write them | Add shadcn/ui components one at a time (copy-in, Radix primitives) for those widgets only; keep plain CSS for the rest |
| Astryx reaches 1.0 or two quarters pass with no `[breaking]` minor, and its bundle is acceptable (or becomes tree-shakeable CSS) | Re-spike it; its agent surface is the best of the four |
| Agents keep producing layout bugs in hand-written CSS despite the guidance and the viewport test | Return to a library; Mantine and Astryx had no overflow with no extra work in the spike |
| The team wants framework-free components | Web components are possible, but TanStack Router is React or Solid only, so this means giving up the router and the Query bindings (see the table) |

**Shortest next steps**

1. Run `npx modern-web-guidance@latest install` in the UI directory (or install the Claude Code plugin) and commit the resulting skill files.
2. Create `frontend/` from `tmp/ui-stack-spike/plain` (router, Query, generated client, native dialog, tab bar, safe-area CSS).
3. Add a Playwright test at a 390 px viewport with touch emulation that fails on horizontal overflow and on interactive targets under 44 px (the spike's `cdp/probe.ts` is the prototype; it found two real overflow bugs).
4. Write the Inbox, Failure and timeline screens against the real OpenAPI contract; add a widget library only when a screen needs one.
5. Add `@types/react` augmentations for new HTML attributes as they appear (`commandfor`, `command`, `closedby` were missing in `@types/react` 19.3.0).

## What the two repositories are

### Astryx (`meta/astryx`)

- **Purpose.** "An open source design system that's fully customizable and agent ready", from Meta, MIT, created 2026-01-09, 31.7k stars, 968 open issues. The README says it grew inside Meta over eight years and powers "13,000+ apps". https://github.com/meta/astryx and https://github.com/meta/astryx/blob/main/README.md
- **What it ships.** 150+ React components, seven themes (`@astryxdesign/theme-*`), page templates and blocks, a CLI (`@astryxdesign/cli`), codemods, a docs site, an experimental `@astryxdesign/native`. Packages: `core`, `cli`, `build`, `themes`, `charts` and `vega` (canary only). https://github.com/meta/astryx/tree/main/packages
- **Stack it assumes.** React 19+ (peer), `@stylexjs/stylex` (peer, `^0.19`), one runtime dependency (`intl-messageformat`). No build plugin is needed: it ships pre-built CSS (`reset.css`, `astryx.css`, a theme's `theme.css`); a source build with `@astryxdesign/build/vite` is optional. https://github.com/meta/astryx/blob/main/packages/core/README.md and https://github.com/meta/astryx/blob/main/apps/example-vite/README.md
- **How an agent consumes it.**
  - `astryx init` writes a guide into `AGENTS.md`/`CLAUDE.md` (component index, rules such as "no raw divs, no style={{}}, use tokens", CLI reference); `astryx build "<idea>"`, `astryx template`, `astryx component <Name>`, `astryx search`, `astryx docs`, `astryx doctor`, `astryx upgrade` answer on demand; `astryx manifest --json` lists every command as JSON. https://github.com/meta/astryx/blob/main/packages/cli/assets/docs/working-with-ai.doc.mjs and https://github.com/meta/astryx/blob/main/packages/cli/README.md
  - An MCP server: `astryx mcp`, whose tools are the CLI manifest; the docs site runs `--docs-only`. https://github.com/meta/astryx/blob/main/docs/specs/AST-121-mcp-server/spec.md
  - A Claude Code and Codex plugin with one skill: `claude plugin marketplace add meta/astryx`. https://github.com/meta/astryx/blob/main/plugins/astryx/README.md
  - The repository's own `AGENTS.md` is the canonical agent instruction file for contributors. https://github.com/meta/astryx/blob/main/AGENTS.md
  - I did not find a root `llms.txt` (unverified for the docs site).
- **Maturity.** README: "Currently in Beta". `@astryxdesign/core` is 0.7.17 (npm, 2026-11-20). 51 GitHub releases between v0.1.1 (2026-06-26) and v0.7.17 (2026-11-20), the last eight in two weeks. Versioning is pre-1.0 by rule: a `[breaking]` change bumps the minor, and the core changelog has a "Breaking" section in 21 versions, including every minor from 0.1.0 to 0.7.0. https://github.com/meta/astryx/blob/main/CONTRIBUTING.md and https://github.com/meta/astryx/blob/main/packages/core/CHANGELOG.md. The changelog title still reads `# @xds/core` (an internal name), and the repository is imported in batches ("chore: land batch 146"), so it is a mirror of an internal repository (inference from commit messages: https://github.com/meta/astryx/commits/main).
- **Maintainers.** The `meta` organization; top committers `cixzhang`, `josephfarina`, `vjeux`. No named maintainers in the README. https://github.com/meta/astryx/graphs/contributors
- **Mobile pieces it has.** `AppShell` with a mobile layout, `MobileNav` (slide-out drawer), `BottomSheet`, `Drawer`, swipe actions on list rows, text fields that keep above the on-screen keyboard (changelog 0.7.17). It has no bottom tab bar (`astryx search "bottom navigation tab bar"` returns TabList, Toolbar, TopNav). https://github.com/meta/astryx/tree/main/packages/core/src
- **Browser floor.** Its own doc: it needs the `Popover` API, CSS anchor positioning and `light-dark()`; Tier 1 is Chrome 125+, Edge 125+, Safari 26+, Firefox 147+; menus and tooltips lose positioning below that. https://github.com/meta/astryx/blob/main/packages/cli/assets/docs/browser-support.doc.mjs
- **Works with the typed client and TanStack?** Yes in principle: nothing in it touches data fetching. Routing needs a `LinkProvider` (a documented component that swaps the `<a>` for a router link). In the spike I passed `href` to `ListItem`, which is a plain anchor (full page load); I did not wire `LinkProvider` (unverified end to end). https://github.com/meta/astryx/blob/main/packages/core/src/Link/LinkProvider.doc.mjs
- **Supply chain.** `@astryxdesign/core` and `@astryxdesign/cli` each have a `postinstall` that only prints a nudge (no network or child process calls found in the scripts; bun blocks them by default). The CLI is a dev dependency but pulls about 200 packages (Babel, jscodeshift, esbuild, postcss, zod). The unscoped npm name `astryx` is an unrelated package, so agents must use the scoped name (the docs warn about it). https://github.com/meta/astryx/blob/main/packages/cli/package.json

### Modern Web Guidance (`GoogleChrome/modern-web-guidance-src`)

- **Purpose.** Source repository for `GoogleChrome/modern-web-guidance`: "a set of skills that embed web platform expertise, best practices, and browser compatibility data directly into your coding agents", to steer them "away from legacy patterns". Apache-2.0, created 2026-01-27, 9.8k stars here and 24.4k on the distribution repository. "Stewarded by the Google Chrome, Microsoft Edge, Mozilla Firefox, and MDN teams." https://github.com/GoogleChrome/modern-web-guidance-src and https://developer.chrome.com/docs/modern-web-guidance
- **What it is, in practice.** It is **not a library and ships no components or tokens.** It is a retrieval skill plus a corpus: 252 `guide.md` files under `guides/` (accessibility, CSS, forms, HTML and web components, performance, PWA, security, UI atoms, behaviours and components, visual design), indexed by 20 feature notes and `web-feature-ids`. The agent runs `npx -y modern-web-guidance@latest search "<2-5 words>"` then `retrieve "<id>"` and gets a short, imperative guide (MANDATORY/DO/DON'T lines, code, fallbacks) with a Baseline block. `legacy-scan` finds legacy patterns (about 20% of the corpus). I ran the published CLI 1.0.1: zero dependencies, 17 MB unpacked, search and retrieve work from local data. Run logs: `tmp/ui-stack-spike/mwg-retrieve2.log`; the skill file: https://github.com/GoogleChrome/modern-web-guidance-src/blob/main/guides/modern-web-guidance/SKILL.md
- **How an agent consumes it.** A skill (`SKILL.md` says to run it first for any HTML, CSS or client JS task and to omit framework names from queries), installed by `npx modern-web-guidance@latest install`, `npx skills add GoogleChrome/modern-web-guidance`, or a Claude Code plugin (`claude plugin marketplace add GoogleChrome/modern-web-guidance`). Node 22+. No MCP server mentioned. https://developer.chrome.com/docs/modern-web-guidance
- **How it stays current.** Releases are frequent (npm: 0.0.203 to 0.0.206 on 2026-11-08 and 09, 1.0.0 on 2026-11-10, 1.0.1 on 2026-11-16), guides are evaluated against models ("prune lowest-common-denominator content that models already know"; eval dashboard: https://googlechrome.github.io/modern-web-guidance-src/). Support data comes from `web-features`, `@mdn/browser-compat-data` and `caniuse-lite` (its `package.json`), written into each retrieved guide. The governance file names the owners (Chrome 2 seats, Edge 1, Firefox/MDN 1, two independents including Lea Verou) and does not describe an update process or cadence. https://github.com/GoogleChrome/modern-web-guidance-src/blob/main/GOVERNANCE.md
- **Stack it assumes.** None: platform HTML, CSS and JS. It has guides for web components, and says "Omit framework/library names" from search queries. It works beside React; it does not replace a component library.
- **Compatibility with the typed client and TanStack.** Not applicable: it touches only the markup, CSS and browser APIs. Two tools I used from it fit our stack directly: TanStack Router's `defaultViewTransition: true` with `same-document-transitions`, and invoker commands with `declarative-dialog-popover-control` (both worked in the spike).

## What "agent friendly" means, from each project's words

| Project | Own words | What it ships for agents |
|---|---|---|
| Mantine | "Mantine offers three ways to support AI coding tools ... updated with every Mantine release." https://mantine.dev/guides/llms/ | `llms.txt` and a 4.6 MB `llms-full.txt`, per-page `.md` files (https://mantine.dev/llms.txt), `@mantine/mcp-server` (tools `search_docs`, `get_item_doc`, `get_item_props`, `list_items`, `get_api`), three skills (`mantine-combobox`, `mantine-form`, `mantine-custom-components`) at https://github.com/mantinedev/skills |
| shadcn/ui | "Open Code. AI-Ready": "Open code for LLMs to read, understand, and improve." https://ui.shadcn.com/docs | Source is copied into the repo, so the agent reads and edits the real component; `llms.txt` (https://ui.shadcn.com/llms.txt); MCP server (`npx shadcn@latest mcp`) to search and install from registries (https://ui.shadcn.com/docs/mcp); a skill (`skills add shadcn/ui`) that reads `components.json` and runs `shadcn info --json` (https://ui.shadcn.com/docs/skills) |
| Astryx | "a person and an AI assistant build the same way"; "Guidance over enforcement" (README). "consistent naming, predictable prop patterns, and a CLI that feeds structured documentation directly into AI context windows" (working-with-ai doc) | `AGENTS.md`/`CLAUDE.md` block, JSON CLI with `manifest`, `component`, `template`, `doctor`, `upgrade` codemods, MCP, Claude/Codex plugin (above); its own contributor docs say an agent reads every byte a command prints, so answers are kept short |
| Plain CSS and web components | The platform is documented on MDN; Modern Web Guidance is the agent layer ("targeted, expert-curated guidelines directly into your agent's context window") | Skill and CLI above; Web Awesome (a web-component library) links an AI page but I read no `llms.txt`, MCP or skill from it (https://webawesome.com/docs/) |

What I measured, from the spike (the spike is one small page, so treat this as anecdote):

- Every option typechecked and built. The agent-friction points were all at the boundary between the library and the types or the router: Mantine's polymorphic `component={Link}` lost TanStack Router's typed `params` (`'id' does not exist in type 'ParamsReducerFn'`), so I wrapped a plain `<Link>`; `@types/react` 19.3.0 has no `commandfor`, `command` or `closedby`, so the plain variant needed a four-line augmentation; Astryx `ListItem href` is not router-aware without `LinkProvider`.
- The Astryx CLI answered component questions in short, accurate blocks (`astryx component SegmentedControl` gave props, import path and a11y notes in about 40 lines), but `astryx build "mobile inbox list with filter chips and detail view"` picked `shell-top-nav` and suggested `course-detail` as alternatives, and said to install `@heroicons/react`. The recommended starting template did not fit the task (log: `tmp/ui-stack-spike/astryx-build-cmd.log`).
- The shadcn CLI `4.23.0` added the components in one command, imports `cn` from the `cn` package (`shadcn-ui/cn`, a clsx plus tailwind-merge replacement) instead of a local `utils.ts`, and writes it as `^0.5.2` (a range, which conflicts with exact pinning; log: `tmp/ui-stack-spike/shadcn-cli.log`). `shadcn init` prompted interactively for confirmation when `components.json` existed, so I did not run it and the spike has no theme tokens (that adds a few kB of CSS at most; inference).

## Comparison

"Floor" is React 19.3.1, TanStack Router 1.170.46, TanStack Query 5.108.2 and `openapi-fetch` 0.17.0, which every option shares.

| | Plain CSS (+ Modern Web Guidance) | shadcn/ui (copy-in on Radix, Tailwind 4) | Mantine 9.8.2 | Astryx 0.7.17 |
|---|---|---|---|---|
| **Agent friendliness (documented)** | Skill and CLI with 252 guides; no library API to learn, but the agent writes all CSS | Open code, `llms.txt`, MCP, skill | `llms.txt`, MCP, three skills | `AGENTS.md` block, JSON CLI, MCP, plugin, codemods |
| **Agent friendliness (spike)** | Reads plainly (98 lines of TSX, 31 of CSS); needed type augmentation; a `fieldset` overflow bug I wrote | 113 lines TSX plus 410 lines of copied components; a grid overflow bug I wrote; class strings are long | 97 lines TSX; polymorphic `Link` typing lost | 123 lines TSX; template matcher misfit; no overflow |
| **Mobile first (provided)** | Whatever we write; the guidance has `form-factor-adaptation` (44 px targets under `pointer: coarse`, safe areas, dynamic viewport units), `responsive-table`, `navbar`, `navigation-drawer`, `stack-drill-down` | Primitives only (the spike used `Dialog`, `ToggleGroup`, `Badge`, `Button`); sizing and layout are ours | `AppShell` with footer, `Modal fullScreen`, responsive props; SegmentedControl fits in one row only by shrinking labels (28 px high) | Most: `AppShell`, `MobileNav`, `BottomSheet`, swipe actions, keyboard-aware inputs; no bottom tab bar |
| **Touch targets measured at 390 px, coarse pointer** | 0 of 50 under 44 px (we set it) | 0 of 50 (we set `min-h-11`) | 10 of 50 under 44 px (segment labels, 28 px; hit area may be larger, unverified) | 6 of 50 under 44 px (segmented items, 24 px); the other controls adapt to coarse pointers by themselves |
| **Horizontal overflow at 390 px** | Bug until I added `min-inline-size: 0` to the filter `fieldset` | Bug until I added `max-w-full` to the toggle group | None | None; but five long segment labels truncate to "a.", "decision...", "ha..." (screenshot `shot-astryx-inbox.png`) |
| **Footprint, JS plus CSS brotli** | 93.2 kB (92.4 + 0.8) | 128.2 kB (119.3 + 8.9) | 158.9 kB (129.1 + 29.8) | 325.7 kB (285.1 + 40.6) |
| **Raw JS / CSS** | 337 kB / 2.5 kB | 430 kB / 55 kB | 488 kB / 253 kB | 1,056 kB / 336 kB |
| **Production packages installed** | 19 (the floor) | 99 (`radix-ui` pulls every primitive; fewer with individual `@radix-ui/*` packages, not measured) | 39 | 28 |
| **All packages incl. dev** | 109 | 219 | 129 | 272 (the CLI adds about 200) |
| **Build chain** | Vite 8 and the React plugin | Adds `tailwindcss` and `@tailwindcss/vite` | Vite only (pre-built `styles.css`) | Vite only on the pre-built path; a StyleX build plugin for own `stylex.create` |
| **Typed client and TanStack** | Native fit | Fit; shadcn documents a TanStack Router install (https://ui.shadcn.com/docs/installation/tanstack-router) | Fit; polymorphic `component={Link}` loses route typing | Fit; links need `LinkProvider`, not wired |
| **Maturity** | The platform; guidance 1.0.1 (2026-11-16), Chrome, Edge, Firefox, MDN stewards | Very widely used; CLI `4.23.0` (2026-10-27); we own the copied code | Mature, `9.8.2` published 2026-11-20; React only ("Mantine is a React library and does not support other frameworks": https://mantine.dev/llms/q-vue-svelte-angular.md) | Beta, 0.x, breaking minors, 51 releases in 21 weeks |
| **Licence** | Apache-2.0 (guidance) | MIT (`shadcn`, `radix-ui` on npm) | MIT (`@mantine/core` on npm) | MIT |

Web components in general (inference): a web-component library or hand-written custom elements removes React from the component layer, but TanStack Router "builds React and Solid applications" (https://tanstack.com/router/latest/docs/framework/react/overview), so a non-React UI loses the router and the Query bindings that the owner's conventions rely on. Material Web is "in maintenance mode pending new maintainers" (https://github.com/material-components/material-web), so it is not a base to build on. I did not measure Web Awesome or Lit (unverified).

## Mobile first: what the platform gives without a framework

Support data below is what `modern-web-guidance` 1.0.1 prints in each retrieved guide (the data comes from `web-features`; `tmp/ui-stack-spike/mwg-retrieve2.log`).

| Feature | Use for us | Baseline status and first versions (from the guide) |
|---|---|---|
| Container queries (size) | Inbox rows become two columns in a wide pane; tables become cards in a narrow container | Widely available since 2023-02-14; Chrome 105, Edge 105, Firefox 110, Safari 16 |
| `:has()` | Style a row or field from its state without JS | Widely available since 2023-12-19; Chrome 105, Firefox 121, Safari 15.4 |
| `light-dark()` and `color-scheme` | Dark mode with no JS | `light-dark()` newly available 2024-05-13 (Chrome 123, Firefox 120, Safari 17.5); `color-scheme` widely since 2022-02-03 |
| Popover API | Menus, filters, tooltips | Newly available since 2025-01-27; Chrome 116, Firefox 125, Safari 17, Safari iOS 18.3 |
| Invoker commands (`commandfor`, `command`) | Open a `<dialog>` with no JS | Newly available since 2025-12-12; Chrome 135, Firefox 144, Safari 26.2 |
| View Transitions (same document) | List to detail morph; TanStack Router `defaultViewTransition` | Newly available since 2025-10-14; Chrome 111, Firefox 144, Safari 18 |
| Scroll snap | Swipeable filter row, drill-down stacks | Widely available since 2020-01-15 |
| Scroll-driven animations | Optional polish only | Newly available since 2026-10-27; Firefox 159 |
| `:user-valid` and `:user-invalid` | Form feedback after interaction | Widely available since 2023-11-02 |
| `inert` | Hide background views in drill-down | Widely available since 2023-04-11 |
| CSS anchor positioning | Tethered dropdowns (we can avoid them on a phone and use sheets) | Guide says **Limited availability**: Chrome 157, Edge 157, Safari 27, not Firefox. Astryx's doc says Baseline 2026 with Firefox 147+. The two sources disagree; unverified which is right |
| `scrollsnapchange` | Active view tracking | Limited availability: Chrome and Edge 129 only; fall back to `IntersectionObserver` |
| `interpolate-size`, `text-wrap: pretty`, `scroll-initial-target` | Not needed | Limited availability |

Other rules the guidance gives that matter on a phone: every control at least 24 px, and at least 44 px under `@media (pointer: coarse)` (WCAG 2.5.8 and 2.5.5); pad fixed bars with `env(safe-area-inset-*)` under `viewport-fit=cover`; use `dvh` rather than `vh`; use `container-type: inline-size` for components and keep media queries for input device and user settings (guide `form-factor-adaptation`, retrieved output in `tmp/ui-stack-spike/mwg-retrieve2.log`). In the spike all four variants rendered a native `<dialog>` or a `role="dialog"` sheet on "Reply" in headless Chrome (`tmp/ui-stack-spike/dialog.log`); the plain variant opens it with `command="show-modal"` and no handler.

Inference: because "Newly available" features (invoker commands, view transitions) are under two years old, the guidance itself says to feature-detect and polyfill or degrade (the retrieved guides carry fallbacks), and the plain variant should treat them as progressive enhancement: a `<dialog>` that opens without view transitions is fine.

## Spike results

Location: `/Users/sergey/Projects/jidoka/tmp/ui-stack-spike/` (git-ignored). Four variants of one page (Inbox list with a five-type filter and a bottom tab bar; a detail route with a Reply dialog or sheet), all on React 19.3.1, TanStack Router 1.170.46 (typed search param and path param), TanStack Query 5.108.2 (`useSuspenseQuery`), and the client generated by `openapi-typescript` 7.13.0 from `shared/openapi.json` with `openapi-fetch` 0.17.0 against a mock `fetch`. Built with Vite 8.3.8 and bun 1.4.4, sizes with `brotli -q 11`. Each variant typechecks with `tsc --strict`. Logs: `plain-build.log`, `mantine-build.log`, `shadcn-build.log`, `astryx-build.log`, `mwg-sizes.log`, `mwg-uniq.log`, `probe.log`, `dialog.log`.

| | JS raw | JS brotli | CSS raw | CSS brotli | Total brotli | Over the plain floor | Prod packages | All packages |
|---|---|---|---|---|---|---|---|---|
| plain | 336,947 | 92,418 | 2,498 | 818 | 93,236 | 0 | 19 | 109 |
| shadcn | 429,816 | 119,310 | 54,924 | 8,915 | 128,225 | +35 kB | 99 | 219 |
| mantine | 488,497 | 129,084 | 253,258 | 29,816 | 158,900 | +66 kB | 39 | 129 |
| astryx | 1,055,761 | 285,055 | 336,146 | 40,599 | 325,654 | +232 kB | 28 | 272 |

(The shadcn figure is a lower bound: no theme tokens were generated. The plain figure is the framework floor plus about 3 kB of our own CSS. Astryx's `astryx.css` is the whole system, not tree-shaken, and its JS built into one 984 kB chunk plus three small ones.)

Reading it (inference): 92 kB of the floor is React, the router and Query, so a library adds 35 to 232 kB on top; for a phone on a mobile network, only Astryx is a large step. Replacing React (for example with Preact through its compat layer) would cut the floor further, but I did not test that TanStack Router and Query run on it (unverified).

Phone checks (headless Chrome 390x844, device scale 2, touch emulation so `pointer: coarse` matched, script `tmp/ui-stack-spike/cdp/probe.ts`, screenshots `tmp/ui-stack-spike/shot-*.png`): the first run found horizontal overflow in plain (scroll width 603 px) and shadcn (481 px), both my own mistakes (a `fieldset` and a grid item with an implicit `min-width: auto`), fixed in one line each; Mantine and Astryx had no overflow in the first run. Touch-target counts are in the table above.

How the code reads: the plain variant is shortest to read and every behaviour is a platform feature an agent can look up (`command="show-modal"`, `container: page / inline-size`, `light-dark()`); its cost is that every pixel decision is ours. shadcn reads as long utility-class strings plus 410 lines of copied components that agents can edit but must keep consistent. Mantine and Astryx read as the shortest component trees; Astryx's are the most declarative (`SegmentedControl`, `ListItem`, `BottomSheet`) and carry their own accessibility and coarse-pointer handling.

## What I could not verify

- Whether "not agent friendly" about Mantine has a basis in practice. I compared only what the projects document and ship, and a one-page spike; no agent run on a real task. Mantine's documented agent surface (llms.txt, MCP, three skills) is as large as shadcn's and narrower than Astryx's.
- Real agent success rates. Astryx's repository has a `vibe-tests` evaluation directory, and Modern Web Guidance publishes an eval dashboard; I did not read the results.
- Astryx `LinkProvider` with TanStack Router, and Astryx behaviour under the app's real tables, forms and long lists. The spike has only a list, a segmented control, a badge and a sheet.
- Whether Mantine's 28 px segment labels have a larger hit area, and the exact Astryx hit area for its 24 px segmented items.
- Physical devices: all checks are headless desktop Chrome with phone metrics and touch emulation. No iOS Safari run; Safari 26 or 27 behaviour for popovers, invoker commands and anchor positioning rests on the guidance and Astryx docs.
- The conflict on anchor positioning support (Firefox 147 per Astryx, unsupported per the guidance data).
- Web Awesome, Lit and other web-component libraries: no spike, no size measurement, no read of their licences (Web Awesome mentions a Pro tier; terms not stated on the page I read).
- Modern Web Guidance's update process and cadence: the governance file does not describe it; the cadence above is inferred from npm publish times.
- Whether `radix-ui`'s count of installed packages falls with individual `@radix-ui/*` imports (inference only).
- A browser-use session started during this research is waiting on a Chrome "Allow remote debugging?" prompt that I did not approve; the headless runs used a separate throwaway Chrome profile under `tmp/ui-stack-spike/cdp/`.
