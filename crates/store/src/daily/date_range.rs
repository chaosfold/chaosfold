use anyhow::{anyhow, Result};
use chrono::{DateTime, Datelike, FixedOffset, Local, NaiveDate, TimeZone, Utc, Weekday};

pub fn default_local_tz_offset_minutes() -> i32 {
    Local::now().offset().local_minus_utc() / 60
}

pub fn make_tz_offset(tz_offset_minutes: i32) -> FixedOffset {
    let clamped = tz_offset_minutes.clamp(-720, 840);
    FixedOffset::east_opt(clamped * 60).expect("clamped timezone offset")
}

pub fn weekday_short(d: NaiveDate) -> String {
    match d.weekday() {
        Weekday::Mon => "Mon",
        Weekday::Tue => "Tue",
        Weekday::Wed => "Wed",
        Weekday::Thu => "Thu",
        Weekday::Fri => "Fri",
        Weekday::Sat => "Sat",
        Weekday::Sun => "Sun",
    }
    .to_string()
}

fn parse_weekday_name(s: &str) -> Option<Weekday> {
    match s {
        "mon" | "monday" => Some(Weekday::Mon),
        "tue" | "tues" | "tuesday" => Some(Weekday::Tue),
        "wed" | "wednesday" => Some(Weekday::Wed),
        "thu" | "thur" | "thurs" | "thursday" => Some(Weekday::Thu),
        "fri" | "friday" => Some(Weekday::Fri),
        "sat" | "saturday" => Some(Weekday::Sat),
        "sun" | "sunday" => Some(Weekday::Sun),
        _ => None,
    }
}

fn resolve_single_date(token: &str, local_today: NaiveDate) -> Result<NaiveDate> {
    let norm = token.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "today" {
        return Ok(local_today);
    }
    if norm == "yesterday" {
        let Some(d) = kernel_core::models::checked_sub_days_date(local_today, 1) else {
            return Err(anyhow!("date underflow resolving 'yesterday'"));
        };
        return Ok(d);
    }
    if let Some(wd_str) = norm.strip_prefix("last-") {
        if let Some(target_wd) = parse_weekday_name(wd_str) {
            let today_num = local_today.weekday().num_days_from_monday() as i64;
            let target_num = target_wd.num_days_from_monday() as i64;
            let mut delta = (today_num - target_num).rem_euclid(7);
            if delta == 0 {
                delta = 7;
            }
            let Some(d) = kernel_core::models::checked_sub_days_date(local_today, delta) else {
                return Err(anyhow!("date underflow resolving '{}'", norm));
            };
            return Ok(d);
        }
    }
    NaiveDate::parse_from_str(token.trim(), "%Y-%m-%d").map_err(|_| {
        anyhow!(
            "invalid date '{}': expected YYYY-MM-DD, today, yesterday, last-<weekday>, <N>d, or FROM..TO",
            token.trim()
        )
    })
}

/// Resolve a user/agent date expression into inclusive `(from_date, to_date)` local `YYYY-MM-DD` bounds.
pub fn resolve_date_spec(
    spec: &str,
    tz_offset_minutes: i32,
    now_utc: DateTime<Utc>,
) -> Result<(String, String)> {
    let tz = make_tz_offset(tz_offset_minutes);
    let local_today = now_utc.with_timezone(&tz).date_naive();
    let trimmed = spec.trim();
    if let Some((a, b)) = trimmed.split_once("..") {
        let from_d = resolve_single_date(a, local_today)?;
        let to_d = resolve_single_date(b, local_today)?;
        if from_d > to_d {
            return Err(anyhow!(
                "invalid date range '{}': start date {} is after end date {}",
                trimmed,
                from_d,
                to_d
            ));
        }
        return Ok((
            from_d.format("%Y-%m-%d").to_string(),
            to_d.format("%Y-%m-%d").to_string(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    let days_token = lower.strip_prefix("last-").unwrap_or(&lower);
    if let Some(num_str) = days_token.strip_suffix('d') {
        if let Ok(days) = num_str.parse::<i64>() {
            let clamped = days.clamp(1, 365);
            let Some(from_d) = kernel_core::models::checked_sub_days_date(local_today, clamped - 1) else {
                return Err(anyhow!("date underflow resolving relative window '{}'", trimmed));
            };
            return Ok((
                from_d.format("%Y-%m-%d").to_string(),
                local_today.format("%Y-%m-%d").to_string(),
            ));
        }
    }
    let single = resolve_single_date(trimmed, local_today)?;
    let formatted = single.format("%Y-%m-%d").to_string();
    Ok((formatted.clone(), formatted))
}

/// Convert inclusive local `[from_date, to_date]` (`YYYY-MM-DD`) into UTC `[start, end_exclusive)` RFC3339 strings.
pub fn local_date_bounds_utc(
    from_date: &str,
    to_date: &str,
    tz_offset_minutes: i32,
) -> Result<(String, String)> {
    let from_d = NaiveDate::parse_from_str(from_date.trim(), "%Y-%m-%d")
        .map_err(|_| anyhow!("invalid from_date '{}'", from_date))?;
    let to_d = NaiveDate::parse_from_str(to_date.trim(), "%Y-%m-%d")
        .map_err(|_| anyhow!("invalid to_date '{}'", to_date))?;
    if from_d > to_d {
        return Err(anyhow!(
            "from_date {} is after to_date {}",
            from_date,
            to_date
        ));
    }
    let tz = make_tz_offset(tz_offset_minutes);
    let Some(start_local) = tz
        .from_local_datetime(&from_d.and_hms_opt(0, 0, 0).expect("midnight"))
        .single()
    else {
        return Err(anyhow!("from_date {} out of representable UTC range", from_date));
    };
    let Some(end_day) = kernel_core::models::checked_add_days_date(to_d, 1) else {
        return Err(anyhow!("to_date {} overflowed", to_date));
    };
    let Some(end_local) = tz
        .from_local_datetime(&end_day.and_hms_opt(0, 0, 0).expect("midnight"))
        .single()
    else {
        return Err(anyhow!("to_date {} out of representable UTC range", to_date));
    };
    Ok((
        start_local
            .with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        end_local
            .with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    ))
}

pub(super) fn to_local_date_time(ts: &str, tz: FixedOffset) -> Option<(String, String)> {
    let trimmed = ts.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let local = dt.with_timezone(&tz);
        return Some((
            local.format("%Y-%m-%d").to_string(),
            local.format("%H:%M").to_string(),
        ));
    }
    if let Some(prefix) = trimmed.get(..10) {
        if NaiveDate::parse_from_str(prefix, "%Y-%m-%d").is_ok() {
            return Some((prefix.to_string(), "00:00".to_string()));
        }
    }
    None
}

pub(super) fn in_local_date_range(local_date: &str, from_date: &str, to_date: &str) -> bool {
    local_date >= from_date && local_date <= to_date
}

pub(super) fn parse_string_vec_json(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

pub(super) fn is_imported_json(raw: &str) -> bool {
    raw.contains("\"imported_from\"") || raw.contains("\"legacy_source\"")
}

pub(super) fn preview_snippet(text: &str, max_chars: usize) -> String {
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in single_line.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}
