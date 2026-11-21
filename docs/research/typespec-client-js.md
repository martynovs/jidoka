# Generating the web UI client from TypeSpec with `@typespec/http-client-js`

Researched 2026-11-21. Spike in `tmp/typespec-client-spike/` (git-ignored; logs `logs-*.log`, minimal repros in `repro/`). Statements marked **inference** are my reasoning, not something a source says; **unverified** means I did not or could not check it.

## Summary and verdict

**Verdict: use the OpenAPI fallback (TypeSpec to OpenAPI 3.2 to `openapi-typescript` + `openapi-fetch`) for now. Do not adopt `@typespec/http-client-js` 0.16.4.**

It does compile the same contract as `@martynovs/typespec-axum`, and the generated code type-checks, but in the spike it produced a client that is wrong at runtime in ways the types do not show: it sends the wrong header names, silently drops some query parameters and falsy values, types `int64` as `bigint` while returning a lossy `number` (and throws when you send a `bigint`), returns a SSE stream as one buffered string that never resolves on a live stream, and throws untyped errors with no error models. Several of these are open upstream bugs.

What would change the verdict (re-run the spike at each):
1. The wire-name fix (microsoft/typespec PR #12347, open since 2026-10-22) and the falsy-value bug (#10264) are released.
2. SSE/streaming gets real support (#6576, "Basic streaming support", open since 2025-03-21, and the emitter's own test ignore list still skips `streaming`).
3. `int64` round-trips as a real `bigint` (or the contract is restricted to `safeint`/`int32`/string-encoded ids, see the table).
4. Typed error responses (a model per non-2xx status) are emitted, or the UI is content with `RestError { status, body: any }`.
5. `Buffer` is gone from the browser path (it is only reached when a `bytes` field is used).

Both routes leave the same gap for SSE: neither generates a typed stream reader. Plan on a small hand-written `fetch` + `ReadableStream` SSE reader typed by the event union that the OpenAPI document does carry (see need 1).

## The eight needs

| # | Need | Documented | Spike result | Citation |
|---|------|-----------|--------------|----------|
| 1 | Streamed responses (SSE) | Not documented. The docs and README say nothing about streaming; the emitter's own conformance list skips `streaming`; issue "Basic streaming support" is open. | `SSEStream<InboxEvent>` compiles without a diagnostic but becomes `inbox(): Promise<string>`: the whole body as text. Against a live local SSE server (an event every 300 ms) `await client.inbox()` was still pending after 2.5 s, 8 events in. No `AsyncIterable`, no `EventSource`. `JsonlStream<T>` is the same: `Promise<string>`. The emitter source has no stream handling except multipart. OpenAPI route: `openapi3` emits an OpenAPI 3.2 `itemSchema` for the stream with the event names and payload `$ref`s, but `openapi-typescript` 7.13.0 types the response `unknown` (the union survives only as `components["schemas"]["InboxEvent"]`, without event names). `openapi-fetch` with `parseAs: "stream"` yields a `ReadableStream`. | `.testignore` [^testignore]; issue #6576 [^i6576]; `tmp/typespec-client-spike/logs-sse-live.log`; `generated/client/src/api/jidokaClientOperations.ts`; `pure/api.d.ts` |
| 2 | Unions and enums | The scenario tests cover inheritance with `@discriminator` (`models/inheritance_discriminator.md`); the Spector suite `type/union/discriminated` is on the ignore list. Issue #7134 (open) says discriminated unions are broken. | `@discriminated(#{envelope:"none", discriminatorPropertyName:"type"})` over five models: works. TS type is `{type:"text"} & Text \| ...`; serializer dispatches on `type` and round-trips (all five kinds, `Date` revived inside `Notice`). **`envelope: "object"` generates code that does not type-check** (`input_ as any.output`, and the serializer ignores the envelope): tsc errors in `serializers.ts`; with named variant models the types are right but the serializer is still flat and wrong. An unknown discriminator logs `console.warn` and passes the raw object through. Plain unions (`string \| int32 \| boolean`, `Text \| Notice`) are typed unions but passed through untransformed, so a `Date` inside an undiscriminated union stays a string at runtime (type lie). Enums are emitted as TypeScript `enum` (a runtime object), not string-literal unions; callers must write `Status.Open`. Issue #12351 (open) adds a mistyped transform for a union of a named union and a scalar. | `.testignore` [^testignore]; issue #7134 [^i7134]; #12351 [^i12351]; `repro/anon-outcome.tsp`, `repro/main-envelope-object.tsp.txt`; `logs-tsc.log`, `logs-tsc2.log`; `logs-run.log` |
| 3 | Optional, nullable, dates, int64, bytes, records, arrays, nested models, scalar constraints | Not documented per type. | `?` and `\| null` kept distinct (`note?: string \| null`, `closedReason: string \| null`) and the serializers pass both through unchanged. `utcDateTime` becomes `Date` (revived on responses, `toISOString()` on requests; `unixTimestamp` and rfc7231 encodings exist). `plainDate` and `duration` stay `string`. `Record<T>` becomes `Record<string, T>`, arrays `Array<T>`, nested models are recursed. **`int64`/`uint64` are typed `bigint` but not converted**: a response value `9007199254740993` arrives as the `number` `9007199254740992` (precision lost, `typeof` is `"number"`), and passing a real `bigint` in a request throws `TypeError: Do not know how to serialize a BigInt`. `@encode(string) int64` is still typed `bigint` and passed through unchanged. `bytes` becomes `Uint8Array` via `Buffer` (Node-only, see need 6). `@pattern`/`@minLength`/`@maxLength`: **types only, not even the type**: `IssueId` is emitted as `export type IssueId = string` and the field is plain `string`; nothing validates (a response with `id: "A"` passed). Same for the OpenAPI route (`openapi-typescript` emits `string`; constraints stay in the JSON Schema). | `generated/client/src/models/models.ts`; `logs-run.log`; `logs-run2.log`; `repro/int64.tsp` |
| 4 | Typed non-2xx errors | Not documented. The code path is `throw createRestError(response)`. | Success type only: `Pet \| NotFound` becomes `Promise<Issue>`. Any non-listed status (the contract's 404 and 409 included) **throws `RestError`** with `status: string` (e.g. `"404"`) and `body: any`; the error models (`Failure`, `NotFound`, `Conflict`) are not emitted at all. Response headers of a 2xx (`Location` on the 201) are dropped. `openapi-fetch` returns `{ data, error, response }` where `error` is typed as the union of the contract's error bodies (verified: `error.code` type-checked, 404 body surfaced). | `generated/client/src/api/issuesClient/issuesClientOperations.ts`; `generated/client/src/helpers/error.ts`; `logs-run.log`; `pure/use.ts`, `logs-fallback-run.log` |
| 5 | Auth and transport | Scenario tests for bearer, basic, key, OAuth2 (`test/scenarios/auth/*.md`). Changelog 0.4.0: OAuth2. | `@useAuth(BearerAuth)` gives a positional `credential: BearerTokenCredential` constructor argument. **Cookie API keys are not implemented**: warning `key-credential-non-header-not-implemented`, so a cookie-session SPA must leave `@useAuth` out of the client contract. Fetch injection works through the runtime's `httpClient: { sendRequest }` option (I used it as the stub; `logs-run.log`), extra policies/middleware through `additionalPolicies` (set a header per call; `logs-run2.log`). `http://` endpoints are refused unless `allowInsecureConnection: true`. **Custom headers are sent under the wrong name**: `@header("x-request-id") requestId` is sent as `request-id`; `@header("traceparent") tp` as `tp`; `@header("authorization") auth` as `auth` (client property name, not wire name). The browser fetch client uses `credentials: "same-origin"` unless the request's `withCredentials` is set; the generated code never sets it (**inference**: a `perCall` policy could set it; not tested). | `test/scenarios/auth/bearer.md` [^bearer]; `repro/auth-cookie.tsp`; `repro/headers.tsp`; `logs-run.log` (`read request headers`); PR #12347 [^p12347] |
| 6 | Runtime footprint and supply chain | `package.json` only. | Generated `package.json` pins `@typespec/ts-http-runtime` `0.2.1` (latest is `0.3.11`, 2026-11-18, from `Azure/azure-sdk-for-js`) and `uri-template` `^2.0.0` (last published 2022-06-28). Runtime tree: 9 packages (`ts-http-runtime`, `http-proxy-agent`, `https-proxy-agent`, `agent-base`, `debug`, `ms`, `tslib`, `uri-template`, `pct-encode`); `ts-http-runtime` is 4.8 MB on disk. No `@azure/*` packages. ESM, `sideEffects: false` and a `browser` export condition in the runtime; no `node:` import ended up in the browser bundle (the `node:` HTTP client is selected out). Bundle (bun, `--target=browser --minify`): one operation 55.8 KB, 17.8 KB gzip; the whole client 56.6 KB, 18.0 KB gzip, so the cost is the runtime, not the operations. `openapi-fetch` 0.17.0, same job: 6.7 KB, 2.7 KB gzip, one runtime dependency that only holds types. **`Buffer` is used by the `bytes` serializers** (`decodeBase64`/`encodeUint8Array`): with `Buffer` removed, decoding a `bytes` field throws `ReferenceError: Buffer is not defined`. Generated `.d.ts`/source needs `@types/node` (`NodeJS`, `Buffer` types) even for a browser target; TypeScript 7.0.2 fails without `"types": ["node"]`. | `client-build/package.json`; `npm ls`; `logs-client-install.log`; bundle commands below; `client-build/nobuf.mjs`; npm registry [^npm] |
| 7 | Maturity | 0.x; README and docs say nothing on stability. | Released monthly on npm: 0.13.0 2026-01-13, 0.14.0 2026-02-10, 0.14.1 2026-03-10, 0.15.0 2026-07-03, 0.16.0 2026-07-14, 0.16.1 2026-08-11, 0.16.2 2026-09-09, 0.16.3 2026-10-08, 0.16.4 2026-11-11. Most are dependency bumps or "version bump only"; features since 0.4.0 are JSDoc emission (0.6), component overrides (0.9). Changelog has no "breaking" section; one incompatible-by-nature change (0.2.0 replaced `@discriminator` unions with `@discriminated`). 55 issues (open and closed) carry the emitter label; open ones include: #6576 streaming, #7134 discriminated unions, #10263 query keys dropped, #10264 falsy values dropped, #11853 no return types on the class methods, and eight filed on 2026-10-22 (#12349 to #12356: `x-www-form-urlencoded` sent as JSON, substring content-type match, `NoAuth` ignored, optional literal headers always sent, ...). PR #12347 (wire names) is open from an outside contributor. The Typespec libraries `streams`, `events`, `sse`, `rest` are marked "preview" on the docs site. | npm registry [^npm]; CHANGELOG [^changelog]; issues [^i6576] [^i7134] [^i10263] [^i10264] [^i11853]; PR [^p12347] |
| 8 | Developer experience | Not documented beyond options (`package-name`, `emitter-output-dir`). | One client class per `interface` (`JidokaClient.issuesClient.list(...)`; operations outside an interface sit on the root client) plus flat exported functions taking a context (`list(ctx, opts)`), which is tree-shakeable in principle. Optional params in an options bag (`ListOptions`); an `onResponse` callback hook. `@list` plus `@pageItems`/`@continuationToken` yields `PagedAsyncIterableIterator<Item, Page, Settings>` with `byPage()` (verified, `repro/paging.tsp`). Class methods lack explicit return types (#11853). Names follow the TypeSpec names, with `_2` suffixes on collisions in `serializers.ts`. **Output is deterministic**: three runs, and a run in a three-emitter config, are byte-identical (`diff -r`). Generated package name is `test-package` unless `package-name` is set. Generated code was not formatted to a house style (no semicolon after class members, stray `;` after functions). | `generated/client/src/jidokaClient.ts`; `repro/paging.tsp`; diffs in the spike section |

## The spike

### Versions that worked together

| Package | Version |
|---|---|
| `@typespec/compiler` | 1.18.0 |
| `@typespec/http` | 1.18.0 |
| `@typespec/rest` | 0.88.0 (peer of `http-client-js`) |
| `@typespec/openapi`, `@typespec/openapi3` | 1.18.0 |
| `@typespec/streams`, `@typespec/events`, `@typespec/sse` | 0.88.0 |
| `@typespec/http-client-js` | 0.16.4 (peers: `http` ^1.18.0, `rest` ^0.88.0, `compiler` ^1.18.0; deps `@typespec/http-client` ^0.17.1, `@typespec/emitter-framework` ^0.22.0, `@alloy-js/*` ^0.25.0) |
| generated client runtime | `@typespec/ts-http-runtime` 0.2.1 (as pinned by the output), `uri-template` 2.0.0 |
| `@martynovs/typespec-axum` | 0.1.0, built from a clone of `github.com/martynovs/typespec-axum` at commit `2629a17`, installed from `npm pack`; **not on npm** (`npm view` returns E404) |
| `typescript` | 5.9.3 passes; 7.0.2 passes only with `"types": ["node"]` |
| `openapi-typescript` / `openapi-fetch` (fallback) | 7.13.0 / 0.17.0 (the versions `ruex` uses) |
| runtime | node 26.13.1, npm 11.20.0, bun for bundling |

Compatibility note: `ruex/api/package.json` pins `@typespec/compiler` and `http` to exactly 1.17.0 and `streams`/`events`/`sse` to 0.87.0. `http-client-js` 0.16.4 needs `>=1.18.0`, so adopting it means moving both the Rust emitter's contract package and `ruex` to 1.18.0. The Rust emitter's peer ranges (`^1.17.0`, `>=0.87.0 <1`) accept 1.18.0 / 0.88.0, and it compiled against them. (Installing the emitter by `file:` link instead of `npm pack` loaded two copies of `@typespec/http` and warned `incompatible-library`; that is an artifact of the link, gone with the tarball.)

### The contract (`tmp/typespec-client-spike/main.tsp`)

It uses the same libraries and imports as `typespec-axum/examples/pets/main.tsp`: `http`, `openapi`, `openapi3`, `streams`, `sse` (`SSEStream`), `events` (`@events`).

```tsp
import "@typespec/http";
import "@typespec/openapi";
import "@typespec/openapi3";
import "@typespec/streams";
import "@typespec/sse";
import "@typespec/events";

using Http;
using OpenAPI;
using SSE;
using Events;

@service(#{ title: "Jidoka spike" })
@info(#{ version: "0.0.1" })
namespace Jidoka;

@minLength(3)
@maxLength(40)
@pattern("^[a-z0-9-]+$")
scalar IssueId extends string;

enum Status {
  open,
  running,
  blocked,
  done,
}

model Labels is Record<string>;

model Issue {
  id: IssueId;
  title: string;
  status: Status;
  /** absent when unset */
  assignee?: string;
  /** present but may be null */
  closedReason: string | null;
  /** absent, or null, or a string */
  note?: string | null;
  createdAt: utcDateTime;
  /** 64-bit */
  sequence: int64;
  budget: uint64;
  labels: Labels;
  counts: Record<int32>;
  tags: string[];
  blob?: bytes;
  due?: plainDate;
  every?: duration;
}

model NewIssue {
  title: string;
  labels?: Labels;
}

model IssuePage {
  items: Issue[];
  next?: string;
}

// Five message kinds, tagged by `type`.
model Text {
  type: "text";
  body: string;
}
model ToolUse {
  type: "tool_use";
  name: string;
  input: Record<string>;
}
model ToolResult {
  type: "tool_result";
  ok: boolean;
  output?: string;
}
model Thinking {
  type: "thinking";
  text: string;
}
model Notice {
  type: "notice";
  level: "info" | "warn";
  at: utcDateTime;
}

@discriminated(#{ envelope: "none", discriminatorPropertyName: "type" })
union Message {
  text: Text,
  tool_use: ToolUse,
  tool_result: ToolResult,
  thinking: Thinking,
  notice: Notice,
}

// A plain (non-discriminated) union.
alias Scalarish = string | int32 | boolean;
model Probe {
  big: int64;
  when: utcDateTime;
  value: Scalarish;
  maybe: Text | Notice;
}

// Outcome of a step: discriminated by `kind`, no envelope (`envelope: "object"` breaks the emitter, see repro/).
@discriminated(#{ envelope: "none", discriminatorPropertyName: "kind" })
union Outcome {
  ok: OutcomeOk,
  failed: OutcomeFailed,
}
model OutcomeOk {
  kind: "ok";
  output: string;
}
model OutcomeFailed {
  kind: "failed";
  reason: string;
  retry: boolean;
}

model Failure {
  code: string;
  message: string;
}

@error
model NotFound {
  @statusCode _: 404;
  @body body: Failure;
}

@error
model Conflict {
  @statusCode _: 409;
  @body body: Failure;
}

@events
union InboxEvent {
  message: Message,
  issue: Issue,
  @contentType("text/plain")
  gone: string,
}

@route("/issues")
interface Issues {
  @get list(
    @query status?: Status,
    @query(#{ explode: true }) label?: string[],
    @query pageToken?: string,
    @query @minValue(1) @maxValue(100) limit?: uint32,
  ): IssuePage;

  @post create(@body issue: NewIssue): {
    @statusCode _: 201;
    @header location: string;
    @body body: Issue;
  } | Conflict;

  @route("{id}") @get read(@path id: IssueId, @header("x-request-id") requestId?: string): Issue | NotFound;

  @route("{id}/messages") @get messages(@path id: IssueId): Message[] | NotFound;

  @route("{id}/outcome") @get outcome(@path id: IssueId): Outcome | NotFound;

  @route("{id}") @delete remove(@path id: IssueId): { @statusCode _: 204 } | NotFound;

  @route("probe") @post probe(@body p: Probe): Probe;
}

@route("/inbox/events")
@get
op inbox(@query since?: string): SSEStream<InboxEvent>;
```

### Commands and results

```sh
cd tmp/typespec-client-spike
npm install --save-exact @typespec/compiler@1.18.0 @typespec/http@1.18.0 @typespec/rest@0.88.0 \
  @typespec/openapi@1.18.0 @typespec/openapi3@1.18.0 @typespec/streams@0.88.0 \
  @typespec/events@0.88.0 @typespec/sse@0.88.0 @typespec/http-client-js@0.16.4 typescript@5.9.3
npx tsp compile . --emit @typespec/http-client-js            # ok, 168 ms, 14 files
npx tsp compile . --emit @typespec/openapi3                  # ok (OpenAPI 3.2.0)
( cd ../refs/typespec-axum && npm pack --pack-destination .. ) && npm install --save-exact ../refs/martynovs-typespec-axum-0.1.0.tgz
npx tsp compile . --config tspconfig.axum.yaml               # ok: generated/rust/{types,axum}.rs
npx tsp compile . --config tspconfig.both.yaml               # axum + http-client-js + openapi3 in one run: ok, no diagnostics
cd client-build && npm install && npx tsc                    # generated client + its package.json
node run.mjs; node run2.mjs; node sse-live.mjs               # stub HttpClient and a live local server
bun build entry-small.mjs --target=browser --minify          # 55.8 KB / 17.8 KB gzip
```

| Step | Result |
|---|---|
| `http-client-js` on the contract | Compiles, no diagnostics, nothing rejected. |
| `typespec-axum` on the same contract | Compiles, no diagnostics. Not built with cargo (**unverified** that the Rust compiles). `@discriminated` is not specially written by that emitter (its README says so), so `Message` is an untagged serde enum; `Option<Option<String>>` for `note?: string \| null`; `int64` is `i64`; dates are `String`. |
| `tsc` on the generated client, first contract | **Failed**: the `envelope: "object"` union (anonymous variants) gave 8 errors in `serializers.ts`; with named variants 2 errors (`Type 'OutcomeOk' is not assignable to type 'Outcome'`). |
| `tsc` after switching `Outcome` to `envelope: "none"` with a `kind` literal | Passes (TS 5.9.3; TS 7.0.2 with `types: ["node"]`). |
| Stub-`HttpClient` script (`run.mjs`) | See "What was silently wrong" below. |
| Determinism | Three regenerations byte-identical; identical again when generated in the three-emitter run. |

### What was silently wrong at runtime (compiled and type-checked, did not work)

All reproduced with `run.mjs`/`run2.mjs` or the `repro/*.tsp` files; none produced a compiler diagnostic.

- **Wrong header names**: `@header("x-request-id")` is sent as `request-id` (and `traceparent` as `tp`). OpenAPI emitted `x-request-id` correctly. Known: PR #12347.
- **Query parameter dropped**: `@query("page-size") pageSize` expands to `/h` (no query); the template variable is `page%2Dsize` while the expand key is `pageSize`. Known: #10263.
- **Falsy values dropped**: `limit: 0` produces no `limit` parameter (`...(options?.limit && {...})`). Known: #10264.
- **`int64`/`uint64`**: typed `bigint`, runtime `number` (precision lost); sending a `bigint` throws.
- **Untransformed unions**: a `Date` inside `Text | Notice` stays a string.
- **No validation**: `@pattern`/`@minLength` are not checked on request or response.
- **SSE**: whole body buffered; a live stream never resolves.
- **Errors**: untyped `RestError`, `status` is a string.
- **2xx response headers** (`Location`) are not returned.

### What the stub-fetch script confirmed as working

List with an enum query, an exploded array (`label=a&label=b`), `pageToken` and `limit=10`; `create` with a JSON body; `read` with a path parameter; five-kind discriminated array round-trip; `Date` revival; fetch/`httpClient` injection; bearer through a policy.

## Shape of the generated code

Files (14, 1,187 lines for this contract): `src/jidokaClient.ts` (classes), `src/api/<client>/…Operations.ts` and `…Context.ts` (one function per operation; the context wraps `getClient` from the runtime), `src/models/models.ts`, `src/models/internal/serializers.ts` (470 lines of transform functions), `src/helpers/*`.

```ts
// src/jidokaClient.ts
export class JidokaClient {
  #context: JidokaClientContext
  issuesClient: IssuesClient
  constructor(endpoint: string, options?: JidokaClientOptions) { /* ... */ }
  async inbox(options?: InboxOptions) { return inbox(this.#context, options); }
}
export class IssuesClient {
  async list(options?: ListOptions) { return list(this.#context, options); };
  async read(id: string, options?: ReadOptions) { return read(this.#context, id, options); };
  /* create, messages, outcome, remove, probe */
}
```

```ts
// src/api/issuesClient/issuesClientOperations.ts (read, trimmed)
export interface ReadOptions extends OperationOptions { requestId?: string }
export async function read(client: IssuesClientContext, id: string, options?: ReadOptions): Promise<Issue> {
  const path = parse("/issues/{id}").expand({ id: id });
  const httpRequestOptions = { headers: { ...(options?.requestId && {"request-id": options.requestId}) } };
  const response = await client.pathUnchecked(path).get(httpRequestOptions);
  if (typeof options?.operationOptions?.onResponse === "function") { options.operationOptions.onResponse(response); }
  if (+response.status === 200 && response.headers["content-type"]?.includes("application/json")) {
    return jsonIssueToApplicationTransform(response.body)!;
  }
  throw createRestError(response);     // 404 NotFound lands here, untyped
}
```

```ts
// src/models/models.ts (excerpts)
export enum Status { Open = "open", Running = "running", Blocked = "blocked", Done = "done" }
export interface Issue {
  id: string;                 // IssueId's pattern/length are gone
  closedReason: string | null;
  note?: string | null;
  createdAt: Date;
  sequence: bigint;           // runtime value is a number
  blob?: Uint8Array;          // decoded with Buffer
  /* ... */
}
export type Message = { type: "text" } & Text | { type: "tool_use" } & ToolUse | /* ... three more */;
```

```ts
// SSE
export async function inbox(client: JidokaClientContext, options?: InboxOptions): Promise<string> { /* ... */
  if (+response.status === 200 && response.headers["content-type"]?.includes("text/event-stream")) { return response.body!; }
```

## Fallback comparison (OpenAPI to `openapi-typescript` + `openapi-fetch`)

Same contract, `@typespec/openapi3` 1.18.0 with `openapi-versions: [3.2.0]` (the `ruex/api/tspconfig.yaml` setting), `openapi-typescript` 7.13.0, `openapi-fetch` 0.17.0, as `ruex/frontend/admin` does. `tsc` passes (`pure/use.ts`).

| | `http-client-js` 0.16.4 | OpenAPI to `openapi-typescript` + `openapi-fetch` |
|---|---|---|
| Moving parts | TypeSpec emitter only | TypeSpec to a JSON file to `openapi-typescript` (dev) + `openapi-fetch` (runtime) |
| Runtime size (one call) | 55.8 KB / 17.8 KB gzip | 6.7 KB / 2.7 KB gzip |
| Runtime packages | 9 | 2 (the second is types only) |
| Header names | wrong (`request-id`) | right (`x-request-id`, verified) |
| Query params, `limit=0` | dash dropped, `0` dropped | right (`limit=0` sent, verified) |
| Errors | throws untyped `RestError` | `{ data, error }`, `error` typed as the contract's error bodies |
| Dates | `Date` (revived) | `string` (parse in your code) |
| `int64` | typed `bigint`, runtime `number` | typed `number`, runtime `number`; same precision loss, but the type does not lie |
| Discriminated unions | work with `envelope: "none"`; `"object"` broken | typed as plain TS unions on the literal field (`switch (m.type)` narrows) |
| Enums | TS `enum` | string-literal union |
| Constraints (`@pattern`...) | dropped | kept in the JSON Schema only; types are `string` |
| SSE | buffered string | `unknown` response type; `parseAs: "stream"` gives a `ReadableStream`; hand-write the reader |
| Fetch injection and middleware | `httpClient`, `additionalPolicies` | `fetch` option, `client.use({ onRequest, onResponse })` (already used in `ruex/frontend/admin/src/state/api.ts` for CSRF and sign-out) |
| Contract drift guard | none beyond the compiler | the OpenAPI file is a second artifact, but `typespec-axum` already emits the same document |
| What you give up | | A generated client class; you write calls as `client.GET("/issues/{id}", ...)` with paths as strings |

Note (**inference**): because `typespec-axum` writes serde types, routes and the OpenAPI document from the same contract, the fallback keeps one source of truth; the OpenAPI file is a build artifact between the contract and `openapi-typescript`, not a hand-maintained one.

## What I could not verify

- That the Rust emitted by `typespec-axum` for this contract builds with cargo (I only compiled the TypeSpec).
- `envelope: "object"` or `@discriminated` under `typespec-axum` (README: "Discriminated unions (`@discriminator`) are not written specially"; I tested only `envelope: "none"`).
- Behaviour in a real browser: I ran Node 26 and bundled for the browser target, but did not load the bundle in a browser; the `withCredentials` remark in need 5 is therefore inference.
- Cross-origin cookie use, CSRF header patterns, and the `credential` handling beyond bearer.
- The fix in PR #12347 (unmerged; I did not build the PR) and whether it would also fix the dash query case (the PR text says it addresses #10263).
- Whether the maintainers consider SSE planned: the issue has one comment and no assignee that I could confirm; I found no roadmap statement.
- An unverified alternative: the Azure-branded `@azure-tools/typespec-ts` emitter; not evaluated (it targets Azure SDK conventions).
- The emitter's behaviour under `@versioned` contracts and multipart (the ignore list names multipart #9155 as broken; not exercised).

## Sources

[^testignore]: https://github.com/microsoft/typespec/blob/main/packages/http-client-js/.testignore (skips `streaming`, `type/union/discriminated`, `payload/multipart`, `parameters/body-root`).
[^changelog]: https://github.com/microsoft/typespec/blob/main/packages/http-client-js/CHANGELOG.md and README https://github.com/microsoft/typespec/blob/main/packages/http-client-js/README.md. Docs: https://typespec.io/docs/emitters/clients/http-client-js/reference/ .
[^bearer]: https://github.com/microsoft/typespec/blob/main/packages/http-client-js/test/scenarios/auth/bearer.md ; `on_response`: https://github.com/microsoft/typespec/blob/main/packages/http-client-js/test/scenarios/http-operations/on_response.md
[^i6576]: https://github.com/microsoft/typespec/issues/6576
[^i7134]: https://github.com/microsoft/typespec/issues/7134
[^i10263]: https://github.com/microsoft/typespec/issues/10263
[^i10264]: https://github.com/microsoft/typespec/issues/10264
[^i11853]: https://github.com/microsoft/typespec/issues/11853
[^i12351]: https://github.com/microsoft/typespec/issues/12351 (and #12349 to #12356, filed 2026-10-22)
[^p12347]: https://github.com/microsoft/typespec/pull/12347
[^npm]: https://www.npmjs.com/package/@typespec/http-client-js (dates and versions from `npm view @typespec/http-client-js time`); https://www.npmjs.com/package/@typespec/ts-http-runtime ; https://www.npmjs.com/package/openapi-fetch
Owner's emitter: https://github.com/martynovs/typespec-axum (README, `examples/pets/main.tsp`; peers `@typespec/compiler` ^1.17.0, `@typespec/events` and `@typespec/streams` `>=0.87.0 <1`, `@typespec/http` and `@typespec/openapi` ^1.17.0). Fallback reference: `/Users/sergey/Projects/ruex/api/tspconfig.yaml`, `/Users/sergey/Projects/ruex/frontend/admin/package.json`, `/Users/sergey/Projects/ruex/frontend/admin/src/state/api.ts`.
