# Spec: One-Time Outpost Enrolment Codes and Ownership Enforcement

## Purpose

Enable Users to enrol new Outposts with short-lived, single-use, hashed enrolment codes over the existing Factory-Outpost link, enforce Outpost ownership on `readReplies`, and allow Factory admins to re-register an Outpost after database loss with a fresh Event stream identity.

## ADDED Requirements

### Requirement: Factory UI API manages hashed, expiring enrolment codes
Signed-in Users SHALL be able to create one-time enrolment codes of at least 128 bits of entropy via `POST /api/outpost-enrolments` (returning the plaintext code once while storing only its SHA-256 hash), list pending codes without secrets via `GET /api/outpost-enrolments` (with `refusedLastHour` for Factory admins), and cancel pending codes via `DELETE /api/outpost-enrolments/{id}` (owner or Factory admin). Code creation SHALL NOT be exposed as a Manager tool.

#### Scenario: Creating and listing an enrolment code never exposes the secret twice
- **WHEN** a signed-in User creates an enrolment code and then calls `GET /api/outpost-enrolments`
- **THEN** the create response includes the plaintext code once (recording `enrolment_made`), and the list response returns the pending code's `id`, `owner`, `createdAt`, and `expiresAt` with no secret or hash

#### Scenario: Unauthenticated request is refused and admins see hourly refusal count
- **WHEN** an unauthenticated caller calls `POST /api/outpost-enrolments`, or a Factory admin calls `GET /api/outpost-enrolments` after refused redemptions
- **THEN** the unauthenticated request receives `401 Unauthorized`, and the admin list response includes the count of `enrolment_refused` Events in the last hour

### Requirement: Restricted unregistered admission redeems enrolment codes atomically
The Factory's Outpost link SHALL admit unregistered peers solely for `enrol` with global rate limiting, format validation, and constant-time hash comparison. A valid code from an unregistered peer SHALL atomically mark the code spent, register the peer under the code's owner, and record `enrolment_redeemed`. Refused attempts SHALL record `enrolment_refused` with no code material, and expired codes SHALL record `enrolment_expired` once.

#### Scenario: Unregistered Outpost enrols once and reuse is refused
- **WHEN** an unregistered Outpost calls `enrol` with a valid code and a second Outpost later presents the same code
- **THEN** the first Outpost is registered under the code's owner and admitted on subsequent calls, while the second attempt is refused and logged as `enrolment_refused` with no code material

#### Scenario: Already-registered Outpost cannot be moved by an enrolment code
- **WHEN** an already-registered Outpost calls `enrol` with another User's valid code
- **THEN** the Factory refuses the call, keeps the original owner unchanged, and leaves the code unspent

### Requirement: Outpost CLI redeems enrolment code on first start
`jidoka-outpost run` SHALL accept `--enrol <code>` (`JIDOKA_OUTPOST_ENROL`, hidden from logs/help env display). When provided, the Outpost SHALL call `enrol` before starting passes; if the Outpost is already registered, it SHALL proceed normally without failing so retries after a lost reply succeed.

#### Scenario: Retrying startup with an already-redeemed Outpost proceeds normally
- **WHEN** an Outpost whose endpoint id is already registered starts with `JIDOKA_OUTPOST_ENROL` set
- **THEN** startup continues into normal passes without failing on `AlreadyRegistered`

### Requirement: Outpost ownership is enforced on `readReplies`
`Service::read_replies` SHALL verify that the requested Worker is currently bound to the calling Outpost, returning `404 Not Found` when another Outpost requests it.

#### Scenario: Another Outpost cannot read a Worker's Inbox replies
- **WHEN** Outpost B calls `readReplies` for a Worker bound to Outpost A
- **THEN** the Factory refuses with `404 Not Found`

### Requirement: Admin re-registration resets an Outpost's Event stream identity
A Factory admin SHALL be able to re-register an existing Outpost via `POST /api/outposts/{id}/reregister`, assigning it a new Event stream identity so its next `readHeld` returns `0` and new Events are accepted from sequence `1`, while preserving all prior Events under the previous stream identity as history.

#### Scenario: Re-registered Outpost starts a fresh Event stream while preserving history
- **WHEN** Outpost A has stored Events up to sequence 5, a Factory admin calls `POST /api/outposts/{id}/reregister`, and Outpost A reconnects with a fresh database
- **THEN** `readHeld` returns `0`, new Events starting at sequence 1 are accepted, and the earlier 5 Events remain queryable as history
