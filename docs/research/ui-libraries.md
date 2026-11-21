# React UI libraries: readability, composability, testability

Measured and researched 2026-11-21. Scope is three criteria only: how readable, composable and testable the code is that *uses* the library, plus agent-friendliness as evidence. CSS quality, bundle size, overflow and touch-target size are out of scope (see [ui-stack.md](./ui-stack.md), whose spike this reuses). Paths starting `T/` are under `tmp/ui-libraries-spike/` (git-ignored). "Inference" is my judgement; "unverified" is what I could not check.

Versions (npm publish dates from `npm view <pkg> time`): React 19.3.1, TanStack Router 1.170.46, TanStack Query 5.108.2; Mantine 9.8.2 (2026-11-20); shadcn CLI 4.23.0 (2026-10-27) with `radix-ui` 1.8.1 (2026-10-12) and Tailwind 4.3.5; React Aria Components 1.22.1 (2026-10-09); Astryx 0.7.17 (2026-11-20); Vitest 5.1.1, happy-dom 21.0.4, jsdom 31.0.1, Testing Library React 16.3.3, user-event 14.6.13, Playwright 1.65.1 driving the installed Google Chrome 157.0.8103.79 headless (no browser download). TypeScript 5.9.3 (not the 7.0.2 that is now on npm), Vite 8.3.8, bun 1.4.4.

## Summary

**Ranking for the three criteria (inference from the measurements below):**

1. **Mantine.** Fewest lines (162 TSX in the baseline, 0 class strings), every task done first try, one shared test file passes in happy-dom (after a 3-line `document.fonts` polyfill) and in jsdom (3 more lines), and it is what ruex already uses. Costs: a provider plus theme object in every test, polymorphic `component={Link}` loses route types (a `createLink` wrapper fixes it), and its Chip input cannot be clicked by role in a real browser.
2. **React Aria Components.** Best testability: no provider, no polyfill in either DOM simulator, role and name queries everywhere, own `@react-aria/test-utils`. Costs: unstyled, so every look is our CSS (35 lines here), and the documented `render` prop does not type-check with TanStack's `Link` (a `createLink` wrapper does).
3. **shadcn/ui on Radix.** Same test file passes in both simulators with zero polyfills; `Button asChild` + `Link` is the only candidate whose typed link needs no wrapper. Costs: the most code to read (198 TSX plus 912 lines of copied components, 54 Tailwind class tokens), and Radix does not return focus to a state-opened dialog's opener (we added about 10 lines).
4. **Plain React with semantic HTML.** Cleanest to read and fully replaceable, but the native `<dialog>` cannot be exercised by happy-dom or jsdom (focus trap and Escape need Playwright; jsdom lacks `showModal`), and we own the chip, dialog and card logic.
5. **Astryx.** Best agent surface (CLI, generated `AGENTS.md`, MCP), most declarative props, but beta (0.7.17), and I found two defects in a small app: `purpose="required"` silently changes the dialog role to `alertdialog`, and in real Chrome Escape stopped closing the dialog once focus moved to any control inside, in 19 of 20 repeated runs (unit tests in happy-dom did not catch it). Dialogs fail under jsdom (`showModal`).

Ranks 3 and 4 are close; 1 and 2 are close. The sample is one small app and one agent (see the caveat section).

**Conditions that flip the ranking:**

| If | Then |
|---|---|
| We must run tests in jsdom with no polyfills, or want no provider in tests | RAC or shadcn move above Mantine |
| We want to own every visual and read the component source | shadcn moves to 1 |
| The UI has few or no modal dialogs and we accept e2e for the rest | Plain moves up to 2 |
| Astryx fixes the Escape and role defects, reaches 1.0 and its dialogs work under jsdom | Re-spike it; its agent tooling is the best of the five |
| Agents keep writing wrong ARIA by hand in our own components | Move toward a library that owns dialogs and focus (Mantine, RAC, shadcn) |

## Comparison

Cells are a few words plus where the evidence is. All numbers are from the identical Inbox app; "task" means the five maintenance tasks below.

| | Readability | Composability | Testability | Agent friendliness |
|---|---|---|---|---|
| **Mantine** | 162 TSX lines, 0 class strings, typed enums (`gap="sm"`); needs `MantineProvider` + theme object (R1) | Typed link needs `createLink` wrapper; 1-file token change with a 10-shade tuple; Chip.Group is controlled and uncontrolled (C1-C4) | Same test file, 3 lines differ; happy-dom needs `document.fonts`, jsdom also `matchMedia` and `ResizeObserver`; exit transition needs `waitFor` (X1) | `llms.txt`, MCP (5 tools), 3 skills; 5 tasks, 1 attempt each, 0 source reads (A1) |
| **RAC** | 175 TSX + 35 CSS lines; no provider; `Key`-typed selection; own CSS for everything (R1) | `createLink` wrapper; documented `render` prop fails to type; `selectedKeys` vs `defaultSelectedKeys` (C1-C4) | Zero polyfills, zero provider, 9/9 in both simulators, native-form validation works in happy-dom (X1) | `llms.txt`, `.md` pages, MCP, skill, test-utils; 5 tasks, 1 attempt each, 0 source reads (A1) |
| **shadcn** | 198 TSX + 912 copied lines; 21 `className` attributes, 54 tokens; Tailwind build (R1) | `Button asChild` + `Link` typed with no wrapper; token change in one CSS file; Radix groups both modes (C1-C4) | Zero polyfills, 9/9 in both simulators; focus return after Escape needed a wrapper (X1) | Open code, `llms.txt`, MCP, skill; 5 tasks, 1 attempt each, 0 source reads, 1 CLI install (A1) |
| **Plain** | 182 TSX + 31 CSS lines, 0 library concepts; we own 64 lines of parts (R1) | `createLink` over our anchor; everything replaceable; we write controlled/uncontrolled ourselves (C1-C4) | 8 pass + 1 known gap in happy-dom; 2 fail in jsdom (`showModal`); Escape and focus trap only in Playwright (X1) | `react.dev/llms.txt`; 5 tasks, 1 attempt each, no library to read (A1) |
| **Astryx** | 183 TSX lines, 0 class strings, `label` instead of children, literal spacing steps; `Theme` provider (R1) | `createLink(Button)`; `as={Router Link}` cannot take `to`; 1-file token change via `defineTheme`; SegmentedControl is controlled only (C1-C4) | 9/9 in happy-dom with 1 aria-label workaround; dialogs fail in jsdom; Escape defect only visible in Chrome (X1) | `astryx init` writes `AGENTS.md`, JSON CLI (18 commands), MCP, plugin; T2 took 2 attempts and 1 source read (A1) |

## Method

One app, five variants in one package (`T/variants/<name>`), sharing only UI-independent code: `T/shared/api.ts` (mock `fetch` against the typed OpenAPI client from the earlier spike), `T/shared/domain.ts` (queries, labels, `validateAnswer`, a delayed `sendReply`) and `T/shared/router.tsx` (TanStack route tree, injected screens, one `Register`, so every variant is typed against the same router). Per variant: `providers.tsx`, `parts.tsx` (MessageCard, FilterBar and FilterChip, Dialog, ConfirmDialog, LinkButton), `screens.tsx` (Root, Inbox, Detail, Issue), CSS if the library needs it.

Screens: an Inbox list of MessageCards with a type filter in the URL, a detail route with a Reply dialog (form, validation, pending) and a Dismiss confirm dialog, and an `/issues/$issue` route. I wrote all five variants from my own knowledge of the libraries, reading their docs only where it says so below.

Tests: one Vitest file per variant (`T/variants/<name>/tests/ui.test.tsx`) with Testing Library, user-event and happy-dom (as ruex) or jsdom (`DOM=jsdom`), plus one Playwright file (`e2e/ui.spec.ts`). Run with `T/t.sh <variant> <happy-dom|jsdom>` and `VARIANT=<name> bunx playwright test`. Logs are in `T/logs/`.

## Readability (R1)

Baseline numbers from `T/metrics.ts` (`T/logs/metrics-baseline.json`), before the maintenance tasks; "names in screens" is the count of distinct library identifiers imported by `screens.tsx`:

| | TSX lines (screens + parts + providers) | `Inbox` function | Library imports (statements / names / modules) | Names in screens | CSS lines | `className` attrs / tokens | Copied library lines | Hidden in a provider, theme or build |
|---|---|---|---|---|---|---|---|---|
| Plain | 182 | 25 | 0 | 0 | 31 | 6 / 6 (semantic names) | 0 | nothing; behaviour is in our `parts.tsx` |
| Mantine | 162 | 22 | 5 / 17 / 3 | 9 | 0 | 0 / 0 | 0 | `MantineProvider`, theme object (primary colour, spacing), stylesheet import |
| shadcn | 198 | 27 | 10 / 25 / 9 | 5 | 49 (theme variables) | 21 / 54 | 912 (11 files) | Tailwind plugin, CSS variables, `cn` helper package |
| RAC | 175 | 27 | 3 / 15 / 2 | 8 | 35 | 6 / 6 (`react-aria-*` hooks) | 0 | nothing required; selection keys are `Key` |
| Astryx | 183 | 22 | 15 / 17 / 13 | 6 | 4 | 0 / 0 | 0 | `Theme` provider, 3 stylesheet imports |

Reading notes (inference unless a path is given):

- **Props as typed enums or class strings.** Mantine (`gap="sm"`, `order={1}`, `variant="light"`), Astryx (`gap={4}` is a literal union `0 | 0.5 | 1 | ... | 10`, `variant: 'primary' | 'secondary' | 'ghost' | 'destructive'`) and RAC (`selectionMode="single"`) use typed props. shadcn puts layout in class strings (`"grid min-h-12 place-items-center"`, 54 tokens in the baseline) that the type checker cannot see; Plain and RAC use a handful of semantic class names.
- **Where a type error shows.** At the call site in all five. The messages differ: RAC's rejected `render` prop produced a multi-line error about `Ref<HTMLSpanElement>` (`T/logs/tsc-rac-0.log`), Mantine's lost route types read "'id' does not exist in type 'ParamsReducerFn<...>'" (`T/logs/typed-link-naive.log`), which does not say the cause is `component={Link}`.
- **Explicit versus hidden.** Mantine's behaviour that matters in tests (exit transitions, portal, `document.fonts` use in `Textarea autosize`) is inside the library (X1). Astryx's `purpose="required"` hides a role change (see its section). Plain has nothing hidden, at the price of owning the code.
- **What the library ships for agents**, from its own sources:

| | Ships | Source |
|---|---|---|
| Mantine | `llms.txt`, a 4.6 MB `llms-full.txt`, per-page `.md`, MCP server `@mantine/mcp-server` (tools `search_docs`, `get_item_doc`, `get_item_props`, `list_items`, `get_api`), skills repo with `mantine-combobox`, `mantine-form`, `mantine-custom-components` | https://mantine.dev/guides/llms/ (fetched 2026-11-21), https://github.com/mantinedev/skills |
| shadcn | Open code you edit, `llms.txt` (component index with doc links), MCP (`npx shadcn@latest mcp`, `mcp init --client claude`), a skill (per the earlier doc; not re-checked) | https://ui.shadcn.com/llms.txt, https://ui.shadcn.com/docs/mcp |
| RAC | `llms.txt`, append `.md` to any docs URL, MCP `@react-aria/mcp` (`claude mcp add react-aria npx @react-aria/mcp@latest`), skill (`npx skills add https://react-aria.adobe.com`), `@react-aria/test-utils` (still "rc") | https://react-aria.adobe.com/ai, /llms.txt, /testing |
| Astryx | `astryx init` wrote a 36-line `AGENTS.md` and a 3-line `GEMINI.md` into the project (`T/AGENTS.md`), a JSON CLI (`astryx manifest --json` lists 18 commands), `astryx mcp`, a Claude/Codex plugin (repo has `plugins/`, `.claude-plugin/`, `.agents/`), a root `AGENTS.md` and `CLAUDE.md` | https://github.com/meta/astryx (listing via `gh api`), `T/logs/astryx-init.log`; the docs site `astryx.atmeta.com/llms.txt` returns a page that tells agents to use the CLI rather than an index (the fetch tool summarised it; treat as partly unverified) |
| Plain React | `react.dev/llms.txt`, an index of `.md` pages (the fetch looked like an llms.txt index but did not name its own URL); for the platform the Modern Web Guidance skill (earlier doc) | https://react.dev/llms.txt |

## Composability

### C1. MessageCard with header, body, actions slots, used twice

One `MessageCard({ header, actions, children })` per variant is used in the Inbox (header = subject, actions = Open link) and in Detail (header = `h1`, actions = Reply, Dismiss, Issue link). Wrappers over `Card` (Mantine, shadcn, Astryx) or a plain `<article>` (Plain, RAC) take the three slots as props; the callers are the same shape in all five (`T/variants/*/src/parts.tsx`). Two findings: shadcn's `Card` is a `div`, so `role="article"` is ours; Astryx's `Card` accepts neither `role` nor `aria-*` (props list from `astryx component Card`), so the `article` element wraps it.

### C2. Typed TanStack `Link` (the exact working pattern per library)

Every variant has `T/variants/<name>/probes/typed-link.check.tsx`: three correct uses plus four `@ts-expect-error` lines (missing `params`, wrong param name, unknown route, wrong search type). All five typecheck, so the errors are real. Every variant also passes a runtime test that clicking the link changes the URL to `/m/1` and, in Chrome, does not reload the page (a window marker survives): `typed link` in `ui.test.tsx` and `typed link navigates client side` in `ui.spec.ts`.

| | Working pattern | First attempt (kept in `T/variants/<name>/naive/naive.tsx`, output in `T/logs/typed-link-naive.log`) |
|---|---|---|
| Plain | `<Link to="/m/$id" params={{ id }} className="btn">`, or `createLink` over our anchor | works |
| Mantine | `const ButtonAnchor = forwardRef<HTMLAnchorElement, ButtonProps & ComponentPropsWithoutRef<"a">>((props, ref) => <Button component="a" ref={ref} {...props} />); export const LinkButton = createLink(ButtonAnchor);` | `<Button component={Link} to="/m/$id" params={{ id: "1" }}>` fails: TS2353 `'id' does not exist in type 'ParamsReducerFn<...>'`; `Anchor component={Link}` also loses `params` and `search`. It compiles only for `to="/"` (used in the nav) |
| shadcn | `<Button asChild><Link to="/m/$id" params={{ id }}>Open</Link></Button>` (typed, no wrapper); or `createLink` over `<a className={cn(buttonVariants({ variant: "outline" }), className)}>` (what the variant uses) | works; missing `params` is an error |
| RAC | `const RacAnchor = forwardRef<HTMLAnchorElement, LinkProps>((props, ref) => <Link ref={ref} className="btn" {...props} />); export const LinkButton = createLink(RacAnchor);` | `<Link render={(props) => <RouterLink {...props} to="/m/$id" params={{ id }} />}>` fails: TS2322, `Ref<HTMLSpanElement>` is not `Ref<HTMLAnchorElement>`; its docs show `render` only for Next.js and React Router (https://react-aria.adobe.com/Link.md). `<Link href="/m/1">` compiles but `href` is an untyped string. RAC also offers a `RouterConfig` type augmentation (`@react-types/shared`, `Href`); I did not try it |
| Astryx | `const LinkButton = createLink(forwardRef<HTMLButtonElement, ComponentProps<typeof Button>>((props, ref) => <Button ref={ref} {...props} />));` then `<LinkButton to="/m/$id" params={{ id }} label="Open" />` (Button takes `label`, not children) | `<Button label="Open" href="/m/1" />` compiles, untyped string; `as={RouterLink}` plus `to=` fails (`'to' does not exist on type ButtonProps`). `LinkProvider` not tried (unverified) |

Exact friction: three of five need a `createLink` wrapper (Mantine, RAC, Astryx), one is a no-op (Plain), one is built in (shadcn `asChild`). The wrapper is 2 to 3 lines and written once.

### C3. FilterChip wrapping a library primitive

`FilterBar({ label, value?, defaultValue?, onChange? })` and `FilterChip({ value })` in `parts.tsx`; callers render `filterValues.map((v) => <FilterChip key={v} value={v} />)`.

```tsx
// Mantine
<Chip.Group value={p.value} defaultValue={p.defaultValue} onChange={(v) => p.onChange?.(v as string)}>
  <Group role="group" aria-label={p.label} wrap="nowrap">{p.children}</Group>
</Chip.Group>
const FilterChip = ({ value }) => <Chip value={value} variant="outline">{typeLabel(value)}</Chip>;

// RAC
<ToggleButtonGroup aria-label={p.label} selectionMode="single" disallowEmptySelection
  selectedKeys={p.value === undefined ? undefined : [p.value]}
  defaultSelectedKeys={p.defaultValue === undefined ? undefined : [p.defaultValue]}
  onSelectionChange={(keys) => { const [k] = keys; if (k !== undefined) p.onChange?.(String(k)); }}>
const FilterChip = ({ value }) => <ToggleButton id={value}>{typeLabel(value)}</ToggleButton>;

// shadcn (Radix reports "" when the active item is clicked again; ignore it)
<ToggleGroup type="single" variant="outline" aria-label={p.label} value={p.value} defaultValue={p.defaultValue}
  onValueChange={(v) => v && p.onChange?.(v)}>
const FilterChip = ({ value }) => <ToggleGroupItem value={value} className="min-h-11">{typeLabel(value)}</ToggleGroupItem>;

// Astryx: SegmentedControl is controlled only, so the uncontrolled mode is our own useState
<SegmentedControl label={p.label} value={p.value ?? inner} onChange={(v) => { setInner(v); p.onChange?.(v); }}>
const FilterChip = ({ value }) => <SegmentedControlItem value={value} label={typeLabel(value)} />;

// Plain: native radios in a fieldset; a context and ~10 lines of controlled/uncontrolled state are ours
```

The Astryx wrapper kept working although `SegmentedControl` was handed a component rather than direct `SegmentedControlItem` children.

### C4. Token change: accent colour and one spacing step

Change: accent `#2563eb` to `#0d9488`, and the Inbox card gap 12/16 px to 24 px. Verified in Chrome with `T/experiments/token-probe.spec.ts` (`T/logs/token-before.log`, `T/logs/token-after.log`); diffs in `T/logs/token-change-<name>.diff`.

| | Files | Diff lines (+ and -) | Concepts touched |
|---|---|---|---|
| Plain | 1 (`style.css`) | 4 | two CSS custom properties |
| RAC | 1 (`style.css`) | 4 | two CSS custom properties |
| Mantine | 1 (`providers.tsx`) | 4 | `createTheme`: a 10-shade `colors.brand` tuple (the primary shade is index 6 by default) and `spacing.md`, which every `md` gap uses |
| shadcn | 1 (`style.css`) | 3 | `--primary` (oklch) and `@theme { --spacing-3 }`, which re-points every `*-3` utility in the app (Tailwind has no per-component spacing token) |
| Astryx | 1 (`providers.tsx`) | 10 | `defineTheme({ extends: neutralTheme, tokens: { "--color-accent": [light, dark], "--spacing-4": "1.5rem" } })`; worked at runtime on the first try with no `theme build`; for SSR the docs recommend `astryx theme build` (not needed for a SPA; flash of unthemed content not checked) |

### C5. Controlled and uncontrolled use of one component

`FilterBar` is used controlled in the Inbox (`value` + `onChange` bound to the URL) and uncontrolled in tests (`defaultValue`); two tests per variant check both (`FilterBar (controlled and uncontrolled)`). Mantine, Radix and RAC support both natively; Astryx needs our `useState`; Plain needs our `useState` and context.

### C6. Replacing a component without rewriting callers

Experiment (`T/experiments/own-confirm.*.tsx`): in each of the four library variants I replaced the library-backed `ConfirmDialog` with a 20-line native `<dialog>` of the same props by changing only `parts.tsx`. `screens.tsx` stayed byte-identical to the baseline and the unchanged test file still passed 9/9 in happy-dom for all four. This holds because callers import the wrapper, not the library. Callers do still import library names directly (`Button`, `Textarea`, `Heading`, `Switch`...): after the tasks: 10 distinct names in Mantine's `screens.tsx`, 9 in RAC's, 8 in shadcn's (the local copies), 7 in Astryx's, 0 in Plain's. Replacing those would touch every call site (inference: this is where "replace without rewriting callers" stops being free).

## Testability

### X1. The shared test file

`ui.test.tsx` covers: choose a filter chip by role and name; arrow-key navigation of the chips; open the confirm dialog (portal) and confirm; submit the reply form with an empty value (validation error) then a value (success); dialog focus trap, Escape, and focus return; an accessibility-tree assertion (landmarks, named group, axe-core with the contrast rule off); controlled and uncontrolled `FilterBar`; typed link navigation. 9 tests. Playwright adds the same flows in Chrome, an `toMatchAriaSnapshot` of the filter group, and `@axe-core/playwright` with contrast on.

The five files differ by very little (`diff` against Plain): Mantine 3 lines, shadcn, RAC and Astryx 9 lines each. The differences are all role names: the confirm dialog is `alertdialog` for shadcn, RAC and Astryx and `dialog` for Mantine and Plain; the filter group is `radiogroup` for shadcn, RAC and Astryx and `group` for Mantine and Plain. Everything is queried by role and accessible name; no `data-testid` or class selector anywhere in the unit tests.

| | happy-dom 21.0.4 | jsdom 31.0.1 | Playwright, Chrome 157 |
|---|---|---|---|
| Plain | 8 pass, 1 `it.fails` (native dialog has no focus trap or Escape in happy-dom) | 2 fail, 1 `it.fails`: `d.showModal is not a function` | 8/8 |
| Mantine | 9/9 | 9/9 (with `matchMedia` and `ResizeObserver` stubs) | 8/8 |
| shadcn | 9/9 | 9/9 | 8/8 |
| RAC | 9/9 | 9/9 | 8/8 |
| Astryx | 9/9 | 3 fail, dialogs: `dialog.showModal is not a function` | 7 pass plus 1 expected failure, `test.fail` (Escape defect) |

Numbers are for the 9-test shared file. After the maintenance tasks each variant has 13 unit tests (`tasks.test.tsx` adds four) and 8 e2e tests; then Plain fails 4 under jsdom and Astryx 5, the rest are unchanged.

What each environment needed, and how many setup lines (`setup.ts` + `render.tsx`; the 21-line `render.tsx` is identical in all five and wraps the router in the shared `Providers`):

| | Setup lines | Polyfills | Provider in every test | Portal and transition problems |
|---|---|---|---|---|
| Plain | 5 + 21 | none | `QueryClientProvider` only | none to find: the dialog stays in the DOM, closed; the role query hides it. No Escape or focus trap in either simulator |
| Mantine | 8 + 21 (+3 for jsdom) | happy-dom: `document.fonts` (`Textarea autosize` crashed on `document.fonts.addEventListener`); jsdom: `matchMedia`, `ResizeObserver` | `MantineProvider` | The modal stays in the DOM for its 200 ms exit transition, so "dialog is gone" needed `waitFor` (first run failed). `env="test"` exists but I did not use it, because it turns off portals and transitions, which is what the test should exercise. Mantine's own Vitest guide lists the same polyfills and a `document.fonts` fallback (https://mantine.dev/guides/vitest/) |
| shadcn | 5 + 21 | none | none | Radix portals work in `screen`. Without an opener-focus hook, focus did not return to the Reply button after Escape (first run failed; fixed in `parts.tsx` with `onOpenAutoFocus`/`onCloseAutoFocus`, about 10 lines), because the dialog is opened from state, not from a `DialogTrigger` |
| RAC | 5 + 21 | none | none | Under jsdom focus return after Escape was asynchronous (first run failed, `waitFor` fixed it). Native-validation `FieldError` worked in happy-dom |
| Astryx | 5 + 21 | none for happy-dom; jsdom would need a `showModal` polyfill (not written) | `Theme` | Every `Button` contains an empty `role="status"` live region, so `getByRole("status")` found 5 elements; our result region needed `aria-label="Result"` to be queryable |

Act warnings and console noise: none in any happy-dom run (`T/logs`, `rg "not wrapped in act"` finds nothing). No fake timers were needed: the 20 ms mock delay is awaited with `waitFor`.

First-run failures of the identical template under happy-dom (the file was fixed afterwards; this is the record): Plain 2 (a Suspense remount that dropped focus on filter change, which was my app bug and applies to all, and the native-dialog gap), Mantine 2 (`document.fonts`, exit transition), shadcn 2 (focus return, `radiogroup` role), RAC 1 (`radiogroup` role), Astryx 4 (ambiguous `status`, `radiogroup` role). The confirm-dialog "is gone" assertion was also my bug: it queried `dialog` while three libraries render `alertdialog`, so it passed vacuously until I fixed it (`T/variants/*/tests/ui.test.tsx`).

Flakiness over 20 repeated runs, happy-dom unit tests (`T/flaky.sh`, `T/logs/flaky-summary.log`) and Playwright with `--repeat-each=20`:

| | Unit, happy-dom, 20 runs (13 tests) | Median wall time | Playwright, 20 repeats of 8 tests |
|---|---|---|---|
| Plain | 20/20 green | 2.2 s | 160/160 |
| Mantine | 20/20 green | 3.3 s | 160/160 |
| shadcn | 20/20 green | 2.4 s | 160/160 |
| RAC | 20/20 green | 2.5 s | 160/160 |
| Astryx | 20/20 green | 2.8 s | 159/160; the one miss is the Escape `test.fail`, which passed once ("expected to fail, but passed"), so the Escape behaviour is intermittent, not constant (`T/logs/flaky-e2e-astryx.log`) |

No flaky test in any variant other than that one. The unit logs are `T/logs/flaky-unit-<name>-<n>.log`.

### Accessibility tree

Unit: `getByRole("main")`, `navigation` named "Sections", the named radio group with 6 radios, and `axe.run` with `color-contrast` off: 0 violations in all five under happy-dom. Chrome: `toMatchAriaSnapshot` of the group and full axe (contrast on) pass in all five. Roles differ by library: native radios (Plain, Mantine `Chip`) in a `group`; `radiogroup` with `role="radio"` buttons (Radix `ToggleGroup`, RAC `ToggleButtonGroup`, Astryx `SegmentedControl`).

Keyboard behaviour can differ: native radios (Plain, Mantine) selected on ArrowRight in Chrome (asserted before I added a Space step). I did not test whether Radix, RAC and Astryx select on ArrowRight alone (Radix toggle groups move focus only, from memory; Astryx's SegmentedControl docs say an arrow key moves the selection; both unverified). The shared test presses ArrowRight then Space, which is valid either way. In real Chrome, Escape closes the native dialog (Plain), Radix, Mantine and RAC from any control inside; Astryx's Escape stopped working after Tab (see its section).

## Per-candidate notes

### Mantine 9.8.2

```tsx
function Inbox() {
  const { type, unread } = useSearch({ from: "/" });
  // ...
  return (
    <Stack>
      <Title order={1}>Inbox</Title>
      <FilterBar label="Filter by type" value={type ?? "all"} onChange={(v) => navigate({ search: (prev) => ({ ...prev, type: toType(v) }) })}>
        {filterValues.map((v) => <FilterChip key={v} value={v} />)}
      </FilterBar>
      {data.map((m) => (
        <MessageCard key={m.id} header={<Text fw={600}>{m.subject}</Text>}
          actions={<LinkButton to="/m/$id" params={{ id: m.id }} aria-label={`Open ${m.subject}`}>Open</LinkButton>}>
          <Group gap="xs">{m.issue} <Badge>{typeLabel(m.type)}</Badge></Group>
        </MessageCard>
      ))}
    </Stack>
  );
}
```

- Form: `useForm({ initialValues, validate, onValuesChange })` with `getInputProps("answer")`; the error is rendered as a description of the textarea (no `role="alert"`), so tests assert `toBeInvalid()` plus `toHaveAccessibleDescription`. That also affects screen-reader announcement (inference: a live region is needed to announce the error on appearance).
- Playwright: the Chip's `input[type=radio]` is not visible (zero size), so `getByRole("radio").click()` times out ("element is not visible"); the working step clicks the label text inside the named group. Assertions by role (`toBeChecked`, `toBeFocused`) work.
- Tests: `MantineProvider` in every render, 1 polyfill under happy-dom, 3 under jsdom, `waitFor` for exit transitions.

### shadcn/ui (CLI 4.23.0, Radix)

```tsx
<Dialog open={p.open} onOpenChange={p.onOpenChange}>
  <DialogContent aria-describedby={undefined} {...focus}>   // focus = onOpenAutoFocus + onCloseAutoFocus, about 10 lines of ours
```

- The CLI installed components non-interactively (`bunx shadcn@latest add alert-dialog card label field switch -y`), but writes `cn` as a `^0.5.2` range dependency (inconsistent with exact pinning; also seen in the earlier spike), and `shadcn init` asks "You are switching from radix to base. Would you like to continue?", so I wrote the theme variables by hand (49 CSS lines). 4.x defaults to Base UI for new projects (inference from that prompt; not verified in the docs). This work used Radix.
- `Field` (copied) does not wire `aria-describedby` for you: the textarea needed `aria-invalid` and `aria-describedby={errorId}` set by hand; `FieldError` brings `role="alert"`.
- `AlertDialog` renders `role="alertdialog"` (the shadcn page for it does not say so: https://ui.shadcn.com/docs/components/radix/alert-dialog) and closes itself on Action.
- 912 copied lines (11 files) are the surface an agent may edit; they are plain TSX with no hidden behaviour, and a failing test could be traced by reading them. The cost is that each component upgrade is a manual diff.

### React Aria Components 1.22.1

```tsx
<ModalOverlay isOpen={p.open} onOpenChange={p.onOpenChange} isDismissable={p.dismissible !== false} isKeyboardDismissDisabled={p.dismissible === false}>
  <Modal><Dialog role={p.role}><Heading slot="title">{p.title}</Heading>{p.children}</Dialog></Modal>
</ModalOverlay>
```

- Form: `<Form><TextField name="answer" validate={...}><Label/><TextArea/><FieldError/></TextField></Form>`; validation, `aria-invalid`, description linking and a submit that is blocked until valid are built in and worked in happy-dom, jsdom and Chrome, with no provider.
- Unstyled: the 35 CSS lines target `.react-aria-ToggleButton[data-selected]`, `[data-entering]`, etc. Styles are state data attributes; no class strings in TSX.
- Subpath imports (`react-aria-components/Link`) exist; I used the root import.
- Test utilities: `@react-aria/test-utils` (rc) for Dialog, RadioGroup, Tabs and more; not used here, role queries were enough (https://react-aria.adobe.com/testing).

### Astryx 0.7.17

```tsx
<SegmentedControl label="Filter by type" value={value} onChange={...}>{/* SegmentedControlItem children */}</SegmentedControl>
<Button label="Send" variant="primary" type="submit" isLoading={reply.isPending} />
<TextArea label="Answer" value={text} onChange={setText} status={error ? { type: "error", message: error } : undefined} />
```

- Props are the most self-describing of the five (`isOpen`, `isLoading`, `label` for text, spacing steps). `astryx component <Name>` printed props, import path and defaults in 20 to 60 lines; I used it for Card, AlertDialog, Dialog, TextArea, Link, Button, SegmentedControl, Switch, with no wrong guess caused by it.
- `AGENTS.md` rules ("no `<div>`, no `style={{}}`, use tokens, themes through the theme editor") were mostly followed; I used raw `<article>`, `<header>`, `<nav>`, `<form>`. I did not run `astryx doctor` or `astryx build` (the earlier doc recorded that `build` picked a poor template).
- **Defect 1 (found at T2, `Dialog.js` lines ~499 and ~767 in `node_modules/@astryxdesign/core/dist/Dialog/`):** `purpose="required"` (documented as "disables Escape and backdrop click") also sets `role="alertdialog"`. Toggling `purpose` while the dialog is open therefore flips its role; `getByRole("dialog", { name: "Answer" })` stopped matching, in unit tests and Playwright (`T/logs/e2e-astryx-T2.log`). Our tests keep the element by reference or use `.or(alertdialog)`.
- **Defect 2 (unverified cause):** in Chrome 157, Escape closes the Reply dialog while focus is on the dialog title (its initial focus) but not after one Tab (Close button, textarea, Cancel): 3 probes (`T/logs/e2e-astryx-debug2.log`), same with `purpose="info"` (`T/logs/e2e-astryx-debug-info.log`). The same flow passes in happy-dom. Plain's native dialog, Mantine, Radix and RAC close from any control. Recorded as `test.fail` in `T/variants/astryx/e2e/ui.spec.ts`; over 20 repeats that test passed once (expected to fail), so the behaviour is intermittent and a race is plausible (unverified).
- `AlertDialog` does not close itself on `onAction` (Radix's Action does), so our wrapper closes it; `description` and `actionLabel` are required props.
- Dialogs call `showModal()`, which jsdom 31 lacks (3 failures); happy-dom has it.

### Plain React

```tsx
// the whole filter, no library
<fieldset className="chips"><legend>{p.label}</legend>
  <ChipContext.Provider value={{ name, value, select }}>{p.children}</ChipContext.Provider></fieldset>
<label className="chip"><input type="radio" name={ctx.name} value={value} checked={ctx.value === value} onChange={() => ctx.select(value)} />{typeLabel(value)}</label>
```

- Native radios give arrow-key selection and a named group for free; `<dialog>` + `showModal()` gives the focus trap, inert background and Escape in a browser. The dirty-form guard is `onCancel={(e) => p.dismissible === false && e.preventDefault()}`.
- Testability gap: the T2 unit test passes vacuously (happy-dom never sends the `cancel` event), so `e2e T2` is the real check. happy-dom runs `showModal()` but has no focus trap, no Escape and no focus return; jsdom has no `showModal`. The unit test for those is marked `it.fails` and Playwright carries them (`dialog traps focus and closes on Escape`, `T2`). In the focus-trap e2e the browser may move focus out to its own UI, so the assertion is "never an element outside the dialog", not "always inside".
- The earlier spike used `commandfor`/`command="show-modal"` to open the dialog without JS; `@types/react` 19.3.0 lacks those attributes and no simulator runs them. I did not run that variant under happy-dom (unverified), and used `ref.showModal()` instead.

## Agent maintenance tasks (A1, single sample)

This is one run by one agent (me) that had also written each baseline, so it is not a benchmark and the same context gave an advantage to code I had already written. The numbers are what happened, from `T/logs/tasks.md`. Tasks: T1 add a filter (an "Unread only" switch kept in the URL), T2 change a dialog's behaviour (the Reply dialog ignores Escape and outside click while the textarea is dirty), T3 add a loading state (Send button busy while the mutation is pending), T4 add a typed route link (to `/issues/$issue?from=`), T5 add tests for T1 to T4.

| | T1 | T2 | T3 | T4 | T5 | Source read |
|---|---|---|---|---|---|---|
| Plain | 1 | 1 | 1 | 1 | 2 | none |
| Mantine | 1 | 1 | 1 | 1 | 1 | none |
| shadcn | 1 (+1 CLI install) | 1 | 1 | 1 | 1 | none |
| RAC | 1 | 1 | 1 | 1 | 1 | none |
| Astryx | 1 (+1 CLI doc read) | 2 | 1 | 1 | 2 | `Dialog.js` (role flip) |

Cells are attempts to reach a clean `tsc` and green tests. First-attempt type errors: 0 for all tasks in all variants (tool errors: none). Where a second attempt happened: Plain T5 (my expectation: TanStack serialises string search values as JSON, so `from=%221%22`), Astryx T2 and T5 (role flip). The per-task libraries' props were all known to me beforehand except Astryx `Switch` (props via `astryx component Switch`). Per-task API used: Mantine `Switch`, `Modal closeOnEscape/closeOnClickOutside`, `Button loading`; shadcn `Switch` (CLI), Radix `onEscapeKeyDown/onInteractOutside`, hand-built pending via `disabled` + `aria-busy` + `Loader2Icon`; RAC `Switch`, `isKeyboardDismissDisabled`, `Button isPending`; Astryx `Switch value/onChange`, `purpose`, `Button isLoading`.

What each variant's busy state looked like to the test (the test accepts any of `disabled`, `aria-disabled`, `aria-busy`, `data-loading`):

- Plain: `aria-busy="true"` and `disabled` (our own attributes).
- Mantine `loading`: `data-loading="true"` and `disabled`; no `aria-busy`.
- shadcn: `aria-busy="true"` and `disabled` (our own attributes; the spinner is a lucide icon).
- RAC `isPending`: `aria-disabled="true"` and `data-pending="true"`; no `aria-busy` and not natively disabled.
- Astryx `isLoading`: `aria-busy="true"`, `aria-disabled="true"` and an `aria-label="Send"`; the text content becomes "SendLoading" (a hidden spinner label), so a text-based query for the button changes while it is busy, a role-and-name query does not.

Source: `T/experiments/busy-probe.test.tsx`, output in `T/logs/busy-probe.log`.

## Cost of Playwright

Cheap here: `@playwright/test` and `@axe-core/playwright` as dev dependencies, `channel: "chrome"` uses the installed Chrome, a `webServer` that runs `vite build && vite preview` per variant. 8 tests take about 9 s including the build. Not needed: browser downloads. Not tried: WebKit and Firefox (the earlier doc flagged Safari as unchecked).

## What I could not verify

- Whether results transfer to a larger app: one list, one detail route, two dialogs, one form. No tables, comboboxes, date pickers, virtual lists or toasts.
- The cause of Astryx's Escape behaviour in Chrome (could be a defect, a Chrome close-watcher interaction, or headless-specific); I did not test headed Chrome, Safari or Firefox.
- Mobile touch behaviour of any dialog or chip (excluded by scope; no device or emulated touch run for these tests).
- Astryx `LinkProvider` with TanStack Router, `astryx doctor`, and the `build` and `template` workflow its `AGENTS.md` prescribes; Astryx and Mantine MCP servers and RAC/shadcn skills were not run, only their descriptions read.
- RAC's `RouterConfig` type augmentation for a typed `href`; Mantine's possible TanStack integration guide (none found; not searched exhaustively).
- shadcn on Base UI (the new CLI default); only Radix was tested.
- Whether Mantine `env="test"` or RAC `test-utils` would shorten tests; neither used.
- The invoker-command (`commandfor`) variant of Plain under happy-dom.
- Whether `react.dev/llms.txt` is an official llms.txt (the fetch tool described the content but not the URL).
- TypeScript 7.0.2 (native) behaviour; everything here type-checks with 5.9.3.

## Single-sample caveat

One agent, one pass, with the baseline written by the same agent. The shared test file was corrected as I went, mostly after failures in the early variants, so later variants started with an easier file. The ranking is a judgement from these measurements, not a statistical result. A different agent, a longer app or a different task mix could reorder places 2 to 4.
