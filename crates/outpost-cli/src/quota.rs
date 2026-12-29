//! Real Subscription quota probes and capability specifications for an Outpost.
//!
//! Parses live quota reports from Agent CLIs (such as `agy usage --json`) and generic JSON files rather than estimating from OpenTelemetry
//! token counts.

use std::path::PathBuf;
use std::str::FromStr;

use jidoka_domain::agent::AgentKind;
use jidoka_domain::strategy::{QuotaReport, SubscriptionId};

/// A configured `(host, kind, model, subscription)` capability advertised by this Outpost (`host:kind:model:subscription`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilitySpec {
    /// Host name on this Outpost.
    pub host: String,
    /// Agent kind able to run `model` under `subscription`.
    pub kind: AgentKind,
    /// Model identifier.
    pub model: String,
    /// Named Subscription backing this `(kind, model)`.
    pub subscription: String,
}

impl FromStr for CapabilitySpec {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let (host, rest) = raw.split_once(':').ok_or_else(|| {
            format!("capability {raw:?} must be host:kind:model:subscription with non-empty fields")
        })?;
        let (kind_name, rest) = rest.split_once(':').ok_or_else(|| {
            format!("capability {raw:?} must be host:kind:model:subscription with non-empty fields")
        })?;
        let (model, subscription) = rest.rsplit_once(':').ok_or_else(|| {
            format!("capability {raw:?} must be host:kind:model:subscription with non-empty fields")
        })?;
        let (host, kind_name, model, subscription) = (
            host.trim(),
            kind_name.trim(),
            model.trim(),
            subscription.trim(),
        );
        if host.is_empty() || model.is_empty() || subscription.is_empty() {
            return Err(format!(
                "capability {raw:?} must be host:kind:model:subscription with non-empty fields"
            ));
        }
        let Some(kind) = AgentKind::from_name(kind_name) else {
            return Err(format!(
                "unknown Agent kind {kind_name:?} in capability {raw:?}"
            ));
        };
        Ok(Self {
            host: host.to_owned(),
            kind,
            model: model.to_owned(),
            subscription: subscription.to_owned(),
        })
    }
}

/// Source of real quota reports for one Subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaProbeKind {
    /// Invoke `agy usage --json`, optionally filtering by group name (for example `"Gemini Models"`).
    Agy {
        /// Optional group name filter (case-insensitive substring).
        group: Option<String>,
    },
    /// Read a generic JSON quota report from a local file.
    JsonFile(PathBuf),
}

/// A configured Subscription quota probe (`subscription=agy`, `subscription=agy:<group>`, or `subscription=json:<path>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaProbeSpec {
    /// Subscription identifier reported to the Factory.
    pub subscription: String,
    /// How to obtain the real quota report.
    pub kind: QuotaProbeKind,
}

impl FromStr for QuotaProbeSpec {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let Some((sub, target)) = raw.split_once('=') else {
            return Err(format!(
                "quota probe {raw:?} must be subscription=agy[:group] or subscription=json:<path>"
            ));
        };
        let subscription = sub.trim();
        let target = target.trim();
        if subscription.is_empty() || target.is_empty() {
            return Err(format!(
                "quota probe {raw:?} requires non-empty subscription and source"
            ));
        }
        let kind = if target == "agy" {
            QuotaProbeKind::Agy { group: None }
        } else if let Some(group) = target.strip_prefix("agy:") {
            let group = group.trim();
            QuotaProbeKind::Agy {
                group: (!group.is_empty()).then(|| group.to_owned()),
            }
        } else if let Some(path) = target.strip_prefix("json:") {
            let path = path.trim();
            if path.is_empty() {
                return Err(format!("quota probe {raw:?} has an empty json file path"));
            }
            QuotaProbeKind::JsonFile(PathBuf::from(path))
        } else {
            return Err(format!(
                "unsupported quota probe source {target:?}; expected agy[:group] or json:<path>"
            ));
        };
        Ok(Self {
            subscription: subscription.to_owned(),
            kind,
        })
    }
}

/// Parse an RFC 3339 timestamp (such as `"2026-12-19T14:58:23Z"` or `"2026-12-19T17:58:23+03:00"`) into Unix epoch milliseconds.
#[must_use]
pub fn parse_rfc3339_ms(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    let sep = trimmed.find(['T', 't'])?;
    let (date_part, rest) = trimmed.split_at(sep);
    let time_and_tz = rest.get(1..)?;
    let (year, month, day) = parse_date_part(date_part)?;
    let (hour, minute, second, tail) = parse_time_part(time_and_tz)?;
    let (frac_ms, tz) = parse_frac_and_tz(tail)?;
    let offset_secs = parse_tz_offset_secs(tz)?;
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_secs;
    Some(secs * 1_000 + frac_ms)
}

fn parse_date_part(date: &str) -> Option<(i64, u32, u32)> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some((year, month, day))
}

fn parse_time_part(time_and_tz: &str) -> Option<(i64, i64, i64, &str)> {
    let hms = time_and_tz.get(..8)?;
    let mut parts = hms.split(':');
    let hour: i64 = parts.next()?.parse().ok()?;
    let minute: i64 = parts.next()?.parse().ok()?;
    let second: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some((hour, minute, second, time_and_tz.get(8..)?.trim()))
}

fn parse_frac_and_tz(tail: &str) -> Option<(i64, &str)> {
    let Some(after_dot) = tail.strip_prefix('.') else {
        return Some((0, tail));
    };
    let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
    let frac = after_dot.get(..digits)?;
    let ms = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().ok()? * 100,
        2 => frac.parse::<i64>().ok()? * 10,
        _ => frac.get(..3)?.parse::<i64>().ok()?,
    };
    Some((ms, after_dot.get(digits..)?))
}

fn parse_tz_offset_secs(tz: &str) -> Option<i64> {
    if tz == "Z" || tz == "z" {
        return Some(0);
    }
    let (sign, rest) = tz
        .strip_prefix('+')
        .map(|r| (1i64, r))
        .or_else(|| tz.strip_prefix('-').map(|r| (-1i64, r)))?;
    if rest.len() != 5 || rest.as_bytes().get(2) != Some(&b':') {
        return None;
    }
    let hours: i64 = rest.get(0..2)?.parse().ok()?;
    let mins: i64 = rest.get(3..5)?.parse().ok()?;
    if hours > 23 || mins > 59 {
        return None;
    }
    Some(sign * (hours * 3_600 + mins * 60))
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse an `agy usage --json` payload into a [`QuotaReport`] for `subscription`.
///
/// Selects the highest-utilization active bucket (breaking ties by earliest `reset_time`) across matching groups.
#[must_use]
pub fn parse_agy_usage(
    subscription: &str,
    group_filter: Option<&str>,
    json: &str,
    now_ms: i64,
) -> Option<QuotaReport> {
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let groups = root.pointer("/command/data/groups")?.as_array()?;
    let filter_lower = group_filter.map(str::to_lowercase);

    let mut binding: Option<(u8, Option<i64>, String)> = None;
    for group in groups {
        if let Some(filter) = &filter_lower {
            let name = group
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_lowercase();
            if !name.contains(filter) {
                continue;
            }
        }
        let Some(buckets) = group.get("buckets").and_then(serde_json::Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            let Some(remaining) = bucket
                .get("remaining_fraction")
                .and_then(serde_json::Value::as_f64)
                .filter(|v| v.is_finite())
            else {
                continue;
            };
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped to [0.0, 100.0] before rounding to u8"
            )]
            let util = ((1.0 - remaining).clamp(0.0, 1.0) * 100.0).round() as u8;
            let window = bucket
                .get("window")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let resets_at_ms = bucket
                .get("reset_time")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_rfc3339_ms);

            let replace = match &binding {
                None => true,
                Some((cur_util, cur_reset, _)) => {
                    util > *cur_util
                        || (util == *cur_util
                            && resets_at_ms.is_some()
                            && cur_reset.is_none_or(|c| resets_at_ms.unwrap_or(i64::MAX) < c))
                }
            };
            if replace {
                binding = Some((util, resets_at_ms, window));
            }
        }
    }

    let (utilization_pct, resets_at_ms, window) = binding?;
    Some(QuotaReport {
        subscription: SubscriptionId::new(subscription),
        utilization_pct,
        window,
        resets_at_ms,
        cooldown_until_ms: None,
        reported_at_ms: now_ms,
    })
}

/// Parse a generic JSON quota report (`{"utilization_pct": 80, "window": "5h", "resets_at_ms": ..., "cooldown_until_ms": ...}`).
#[must_use]
pub fn parse_generic_quota(subscription: &str, json: &str, now_ms: i64) -> Option<QuotaReport> {
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let util_u64 = root.get("utilization_pct")?.as_u64()?;
    let utilization_pct = u8::try_from(util_u64.min(100)).ok()?;
    let window = root
        .get("window")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("default")
        .to_owned();
    let resets_at_ms = root
        .get("resets_at_ms")
        .and_then(serde_json::Value::as_i64)
        .or_else(|| {
            root.get("resets_at")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_rfc3339_ms)
        });
    let cooldown_until_ms = root
        .get("cooldown_until_ms")
        .and_then(serde_json::Value::as_i64);
    Some(QuotaReport {
        subscription: SubscriptionId::new(subscription),
        utilization_pct,
        window,
        resets_at_ms,
        cooldown_until_ms,
        reported_at_ms: now_ms,
    })
}

/// Execute one configured quota probe and parse its real quota report.
#[must_use]
pub fn run_probe(spec: &QuotaProbeSpec, now_ms: i64) -> Option<QuotaReport> {
    run_probe_as(spec, now_ms, None)
}

pub(crate) fn run_probe_as(
    spec: &QuotaProbeSpec,
    now_ms: i64,
    user: Option<&str>,
) -> Option<QuotaReport> {
    run_probe_with_bin_as(spec, now_ms, "agy", user)
}

/// Execute one configured quota probe using `agy_bin` as the `agy` executable.
#[must_use]
pub fn run_probe_with_bin(
    spec: &QuotaProbeSpec,
    now_ms: i64,
    agy_bin: &str,
) -> Option<QuotaReport> {
    run_probe_with_bin_as(spec, now_ms, agy_bin, None)
}

fn run_probe_with_bin_as(
    spec: &QuotaProbeSpec,
    now_ms: i64,
    agy_bin: &str,
    user: Option<&str>,
) -> Option<QuotaReport> {
    match &spec.kind {
        QuotaProbeKind::Agy { group } => {
            let output = crate::agent_files::shell_with_path(user, "exec \"$1\" usage --json")
                .ok()?
                .arg(agy_bin)
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8(output.stdout).ok()?;
            parse_agy_usage(&spec.subscription, group.as_deref(), &text, now_ms)
        }
        QuotaProbeKind::JsonFile(path) => {
            let text = std::fs::read_to_string(path).ok()?;
            parse_generic_quota(&spec.subscription, &text, now_ms)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc3339_timestamps_utc_and_offset() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.Z"), Some(1_000));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.5Z"), Some(1_500));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.25Z"), Some(1_250));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.2567Z"), Some(1_256));
        assert_eq!(parse_rfc3339_ms("1970-01-01T03:00:00+03:00"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("1970-01-01T00:00:00-01:00"),
            Some(3_600_000)
        );
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00+25:00"), None);
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00+0100"), None);
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00UTC"), None);
        assert_eq!(parse_rfc3339_ms("not-a-timestamp"), None);
    }

    #[test]
    fn parses_live_agy_usage_worst_active_bucket() {
        let payload = r#"{
            "command": {
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                { "id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.90, "reset_time": "2026-12-25T00:00:00Z" },
                                { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.20, "reset_time": "2026-12-19T18:00:00Z" }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                { "id": "3p-5h", "window": "5h", "remaining_fraction": 0.05, "reset_time": "2026-12-19T17:00:00Z" }
                            ]
                        }
                    ]
                }
            }
        }"#;

        let gemini = parse_agy_usage("sub-agy-gemini", Some("Gemini"), payload, 1_000).unwrap();
        assert_eq!(gemini.subscription, SubscriptionId::new("sub-agy-gemini"));
        assert_eq!(gemini.utilization_pct, 80);
        assert_eq!(gemini.window, "5h");
        assert_eq!(
            gemini.resets_at_ms,
            parse_rfc3339_ms("2026-12-19T18:00:00Z")
        );

        let all = parse_agy_usage("sub-agy-all", None, payload, 1_000).unwrap();
        assert_eq!(all.utilization_pct, 95);
    }

    #[test]
    fn parses_specs_and_runs_json_file_probe() {
        let cap: CapabilitySpec = "mac-a:pi:gemini-neon:sub-agy".parse().unwrap();
        assert_eq!(cap.kind, AgentKind::Pi);
        assert_eq!(cap.model, "gemini-neon");
        let colon_model: CapabilitySpec = "mac-a:pi:sonnet:high:sub-claude".parse().unwrap();
        assert_eq!(colon_model.model, "sonnet:high");
        assert_eq!(colon_model.subscription, "sub-claude");
        drop("bad".parse::<CapabilitySpec>().unwrap_err());
        drop("mac-a:pi".parse::<CapabilitySpec>().unwrap_err());
        drop("mac-a:pi:m".parse::<CapabilitySpec>().unwrap_err());
        drop("mac-a:pi::sub".parse::<CapabilitySpec>().unwrap_err());
        drop("mac-a:unknown:m:s".parse::<CapabilitySpec>().unwrap_err());

        let agy_probe: QuotaProbeSpec = "sub-agy=agy:Gemini Models".parse().unwrap();
        assert_eq!(
            agy_probe.kind,
            QuotaProbeKind::Agy {
                group: Some("Gemini Models".to_owned())
            }
        );
        drop("sub-agy=agy".parse::<QuotaProbeSpec>().unwrap());
        drop("invalid".parse::<QuotaProbeSpec>().unwrap_err());
        drop("=agy".parse::<QuotaProbeSpec>().unwrap_err());
        drop("sub=json:".parse::<QuotaProbeSpec>().unwrap_err());
        drop("sub=bogus:x".parse::<QuotaProbeSpec>().unwrap_err());

        let dir = std::env::temp_dir().join(format!("jidoka-quota-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("quota.json");
        std::fs::write(
            &path,
            r#"{"utilization_pct": 65, "window": "5h", "resets_at": "2026-12-19T18:00:00Z", "cooldown_until_ms": 9999}"#,
        )
        .unwrap();
        let file_probe: QuotaProbeSpec = format!("sub-codex=json:{}", path.display())
            .parse()
            .unwrap();
        let report = run_probe(&file_probe, 2_000).unwrap();
        assert_eq!(report.utilization_pct, 65);
        assert_eq!(report.window, "5h");
        assert_eq!(report.cooldown_until_ms, Some(9_999));
        assert_eq!(report.reported_at_ms, 2_000);

        // Exercise the Agy probe branch via a fake executable script.
        let fake_agy = dir.join("fake-agy");
        std::fs::write(
            &fake_agy,
            "#!/bin/sh\n[ \"$#:$1:$2\" = '2:usage:--json' ] || exit 2\necho '{\"command\":{\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"window\":\"5h\",\"remaining_fraction\":0.3,\"reset_time\":\"2026-12-19T18:00:00Z\"}]}]}}}'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let agy_report = run_probe_with_bin(&agy_probe, 3_000, fake_agy.to_str().unwrap()).unwrap();
        assert_eq!(agy_report.utilization_pct, 70);
        assert_eq!(
            run_probe_with_bin(&agy_probe, 3_000, "/nonexistent/agy"),
            None
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
