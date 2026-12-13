use crate::engine_port::ProviderQuotaSnapshot;

fn parse_ascii_digits(raw: &str) -> Option<i64> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

fn parse_rfc3339_to_utc(trimmed: &str) -> Option<String> {
    if !trimmed.is_ascii() {
        return None;
    }
    let t_pos = trimmed.find(['T', 't'])?;
    let date_str = &trimmed[..t_pos];
    let time_and_tz = &trimmed[t_pos + 1..];
    if date_str.len() != 10
        || date_str.as_bytes()[4] != b'-'
        || date_str.as_bytes()[7] != b'-'
    {
        return None;
    }
    let y = parse_ascii_digits(&date_str[0..4])?;
    let m = parse_ascii_digits(&date_str[5..7])?;
    let d = parse_ascii_digits(&date_str[8..10])?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let days = days_from_civil(y, m, d);
    if civil_from_days(days) != (y, m as u32, d as u32) {
        return None;
    }

    let (time_part, offset_mins): (&str, i64) =
        if let Some(rest) = time_and_tz.strip_suffix(['Z', 'z']) {
            (rest, 0)
        } else if time_and_tz.len() >= 11 {
            let tz_start = time_and_tz.len() - 6;
            let tz = &time_and_tz[tz_start..];
            let tz_bytes = tz.as_bytes();
            let sign = match tz_bytes[0] {
                b'+' => 1_i64,
                b'-' => -1_i64,
                _ => return None,
            };
            if tz_bytes[3] != b':' {
                return None;
            }
            let off_h = parse_ascii_digits(&tz[1..3])?;
            let off_m = parse_ascii_digits(&tz[4..6])?;
            if !(0..=23).contains(&off_h) || !(0..=59).contains(&off_m) {
                return None;
            }
            (&time_and_tz[..tz_start], sign * (off_h * 60 + off_m))
        } else {
            return None;
        };

    let hms_part = match time_part.split_once('.') {
        Some((hms, frac)) => {
            if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            hms
        }
        None => time_part,
    };

    let mut segs = hms_part.split(':');
    let hh_s = segs.next()?;
    let mm_s = segs.next()?;
    let ss_s = segs.next();
    if segs.next().is_some() || hh_s.len() != 2 || mm_s.len() != 2 {
        return None;
    }
    let hh = parse_ascii_digits(hh_s)?;
    let mm = parse_ascii_digits(mm_s)?;
    if !(0..=23).contains(&hh) || !(0..=59).contains(&mm) {
        return None;
    }
    if let Some(ss_s) = ss_s {
        if ss_s.len() != 2 {
            return None;
        }
        let ss = parse_ascii_digits(ss_s)?;
        if !(0..=60).contains(&ss) {
            return None;
        }
    }

    let local_mins = days * 1440 + hh * 60 + mm;
    let utc_mins = local_mins - offset_mins;
    let utc_days = utc_mins.div_euclid(1440);
    let rem_mins = utc_mins.rem_euclid(1440);
    let utc_hh = rem_mins / 60;
    let utc_mm = rem_mins % 60;
    let (uy, um, ud) = civil_from_days(utc_days);
    Some(format!("{uy:04}-{um:02}-{ud:02} {utc_hh:02}:{utc_mm:02} UTC"))
}

pub(super) fn format_quota_reset_utc(raw: &str) -> String {
    let trimmed = raw.trim();
    parse_rfc3339_to_utc(trimmed).unwrap_or_else(|| trimmed.to_string())
}

pub(super) fn format_provider_quota_summary(
    snapshot: &ProviderQuotaSnapshot,
) -> Option<(String, String)> {
    let mut group_parts = Vec::with_capacity(snapshot.groups.len());
    for group in &snapshot.groups {
        let mut bucket_parts = Vec::with_capacity(group.buckets.len());
        for bucket in &group.buckets {
            if !bucket.remaining_fraction.is_finite() {
                continue;
            }
            let pct = (bucket.remaining_fraction.clamp(0.0, 1.0) * 100.0).round() as u64;
            let label = match bucket.window.as_str() {
                "weekly" => "Weekly",
                "5h" => "5h",
                other if !other.is_empty() => other,
                _ => bucket.name.as_str(),
            };
            match bucket
                .reset_time
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(ts) => {
                    let formatted = format_quota_reset_utc(ts);
                    bucket_parts.push(format!("{label} {pct}% left (resets {formatted})"));
                }
                None => bucket_parts.push(format!("{label} {pct}% left")),
            }
        }
        if bucket_parts.is_empty() {
            continue;
        }
        group_parts.push(format!("{}: {}", group.name, bucket_parts.join(", ")));
    }
    if group_parts.is_empty() {
        return None;
    }
    let header = if snapshot.provider_display_name.trim().is_empty() {
        "Quota".to_string()
    } else {
        format!("Quota ({})", snapshot.provider_display_name)
    };
    let status = format!("{header}: {}", group_parts.join(" | "));
    let note = format!("{header}: {}", group_parts.join(" · "));
    Some((status, note))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_port::{ProviderQuotaBucket, ProviderQuotaGroup};

    #[test]
    fn format_quota_reset_utc_converts_offsets_and_preserves_non_rfc3339() {
        assert_eq!(
            format_quota_reset_utc("2026-04-10T14:30:00Z"),
            "2026-04-10 14:30 UTC"
        );
        assert_eq!(
            format_quota_reset_utc("2026-04-10t01:15:45.123z"),
            "2026-04-10 01:15 UTC"
        );
        assert_eq!(
            format_quota_reset_utc("2026-04-10T01:30:00+02:00"),
            "2026-04-09 23:30 UTC"
        );
        assert_eq!(
            format_quota_reset_utc("2026-04-10T22:30:00-05:00"),
            "2026-04-11 03:30 UTC"
        );
        assert_eq!(
            format_quota_reset_utc("2026-04-10T14:30:00"),
            "2026-04-10T14:30:00"
        );
        assert_eq!(format_quota_reset_utc("next Monday"), "next Monday");
    }

    #[test]
    fn format_provider_quota_summary_skips_empty_groups_and_non_finite_buckets() {
        let all_empty = ProviderQuotaSnapshot {
            provider_id: "agy".to_string(),
            provider_display_name: "Antigravity".to_string(),
            groups: vec![
                ProviderQuotaGroup {
                    name: "Empty".to_string(),
                    description: None,
                    buckets: Vec::new(),
                },
                ProviderQuotaGroup {
                    name: "Bad".to_string(),
                    description: None,
                    buckets: vec![ProviderQuotaBucket {
                        id: "b".to_string(),
                        name: "b".to_string(),
                        window: "5h".to_string(),
                        remaining_fraction: f64::NAN,
                        reset_time: None,
                        description: None,
                    }],
                },
            ],
        };
        assert!(format_provider_quota_summary(&all_empty).is_none());

        let mixed = ProviderQuotaSnapshot {
            provider_id: "agy".to_string(),
            provider_display_name: "Antigravity".to_string(),
            groups: vec![
                ProviderQuotaGroup {
                    name: "Empty".to_string(),
                    description: None,
                    buckets: Vec::new(),
                },
                ProviderQuotaGroup {
                    name: "Claude".to_string(),
                    description: None,
                    buckets: vec![
                        ProviderQuotaBucket {
                            id: "bad".to_string(),
                            name: "bad".to_string(),
                            window: "5h".to_string(),
                            remaining_fraction: f64::INFINITY,
                            reset_time: None,
                            description: None,
                        },
                        ProviderQuotaBucket {
                            id: "weekly".to_string(),
                            name: "weekly".to_string(),
                            window: "weekly".to_string(),
                            remaining_fraction: 0.75,
                            reset_time: Some("2026-04-10T01:30:00+02:00".to_string()),
                            description: None,
                        },
                    ],
                },
            ],
        };
        let (status, note) = format_provider_quota_summary(&mixed).expect("non-empty summary");
        assert_eq!(
            status,
            "Quota (Antigravity): Claude: Weekly 75% left (resets 2026-04-09 23:30 UTC)"
        );
        assert_eq!(note, status);
    }
}
