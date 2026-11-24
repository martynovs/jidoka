//! A Host that fails ([events](../../../docs/events.md#a-host-or-an-outpost-that-fails)): what the Factory does about its Workers, by the rules
//! of `jidoka_domain::hosts`. A Role's work is held to two thresholds counted from the fault, each a setting of the Role in the layers.

/// How long after the fault of a Host, in milliseconds, new work of a Role is still placed on it, unless a layer of the configuration says
/// another for the Role.
pub const FAST: i64 = 5 * 60 * 1000;

/// How long after the fault of a Host, in milliseconds, a Worker of a Role stays on it before another takes its place, unless a layer says
/// another for the Role.
pub const SLOW: i64 = 15 * 60 * 1000;
