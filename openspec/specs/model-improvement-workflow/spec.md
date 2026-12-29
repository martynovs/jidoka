# model-improvement-workflow Specification

## Purpose

Make Jidoka model audits repeatable and distinguish assurance about a bounded model from evidence about running code.

## Requirements

### Requirement: Model audits follow the implementation
The repository SHALL provide a project-local Agent skill that maps model actions and guards to the corresponding implementation, records assumptions and excluded behavior, and identifies important interleavings that the current model cannot reach or represent.

#### Scenario: An Agent audits a protocol with a crash window
- **WHEN** a protocol performs an observation, an external effect, and a durable write at separate boundaries
- **THEN** the audit identifies which actions represent those boundaries, what can change between them, and which critical interleavings have a deterministic scenario or reachability witness

### Requirement: Counterexamples are classified before defect claims
The workflow SHALL distinguish a model or property mismatch from a trace admitted by the implementation. A defect SHALL NOT be called reproduced unless a focused test through the existing implementation reproduces it on wrq. If a safeguard or environment limit prevents reproduction, the audit SHALL state that limitation.

#### Scenario: A model admits an ordering the implementation prevents
- **WHEN** a counterexample depends on a transition blocked by an implementation guard
- **THEN** the audit records the guard and classifies the trace as a model mismatch, not a reproduced defect

### Requirement: Model verification is scoped and reports its limits
The skill SHALL use Jidoka’s existing simulation, exhaustive wrq checking, and Rust replay conventions. Its report SHALL distinguish reachability, exhaustive checking of the configured finite model, and replay coverage. A paused or failed check SHALL NOT be reported as a pass.

#### Scenario: An Agent runs the workflow from a fresh Jidoka checkout
- **WHEN** the Agent follows the skill’s instructions for a registered model
- **THEN** the commands require no wrq source checkout, keep exploration under `tmp/`, and do not build, lint, or test Rust locally
