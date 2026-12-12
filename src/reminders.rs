//! Background reminder worker.
//!
//! Polls the local tasks database every `POLL_SECONDS` for tasks whose
//! `reminder_at` has passed but have not yet fired, fires a Windows toast for
//! each, and writes `notified = 1` so we do not double-fire.
//!
//! Quiet hours are honoured here too: if the current local time is inside
//! the configured quiet window the reminder is rescheduled to the moment
//! the quiet window ends (UTC), so it fires once on the user's first active
//! moment after the window closes. That reschedule persists, which is the
//! intended behaviour: the user said "don't bother me between 23:00 and
//! 07:00", and we listen.

use chrono::{Local, SecondsFormat, Timelike, Utc};
use directories::ProjectDirs;
use std::path::PathBuf;
use std::time::Duration;

pub const POLL_SECONDS: u64 = 30;

pub fn spawn_worker() {
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(POLL_SECONDS));
        if let Err(error) = run_once() {
            eprintln!("Dayflow reminder worker: {error}");
        }
    });
}

fn run_once() -> Result<(), String> {
    let project_dirs = ProjectDirs::from("com", "Dayflow", "Dayflow")
        .ok_or_else(|| "Could not find a suitable application data directory".to_string())?;
    let dir = project_dirs.data_dir();
    std::fs::create_dir_all(dir).map_err(|e| format!("{e}"))?;
    let path: PathBuf = dir.join("dayflow.db");
    let conn = rusqlite::Connection::open(&path).map_err(|e| format!("{e}"))?;
    let store = crate::db::Store::open_already_prepared(conn)?;

    let prefs = store.load_notification_prefs();
    if !prefs.enabled {
        return Ok(());
    }

    let now_utc = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut ready: Vec<crate::db::Task> = store.due_reminders(&now_utc)?;

    if ready.is_empty() {
        return Ok(());
    }

    // Split off quiet-time reminders and reschedule them so the worker stays
    // focused on the things the user has agreed to be notified about *now*.
    let (now_buckets, deferred): (Vec<crate::db::Task>, Vec<crate::db::Task>) = ready
        .drain(..)
        .partition(|_task| !is_quiet_now(&prefs));
    for task in deferred {
        if let Some(next) = after_quiet(&prefs) {
            let _ = store.update_task_schedule(task.id, task.due_at.as_deref(), Some(&next));
        }
    }
    ready = now_buckets;

    for task in &ready {
        let due_label = task
            .due_at
            .as_deref()
            .and_then(crate::db::format_local_calendar_day)
            .map(|day| day.format("%a %d %b").to_string());
        let title = if task.done {
            format!("Completed: {}", task.title)
        } else {
            task.title.clone()
        };
        let body = match due_label {
            Some(label) => format!("Due {label}. Reminder fired."),
            None => "Reminder fired.".to_string(),
        };
        let outcome = send_native_toast(&title, &body);
        match outcome {
            Ok(()) => {
                let _ = store.mark_reminder_fired(task.id);
            }
            Err(_) => {
                // Don't mark as fired on failure; the next pass will retry.
            }
        }
    }

    Ok(())
}

fn is_quiet_now(prefs: &crate::db::NotificationPrefs) -> bool {
    let Some(from) = prefs.quiet_from.as_deref().and_then(parse_hhmm) else {
        return false;
    };
    let Some(to) = prefs.quiet_to.as_deref().and_then(parse_hhmm) else {
        return false;
    };
    let now = Local::now();
    let now_minutes = now.hour() as i32 * 60 + now.minute() as i32;
    in_window(now_minutes, from, to)
}

/// Whether `now_minutes` (minutes past local midnight) falls inside the
/// `from`..`to` window.  Handles windows that cross midnight.
fn in_window(now_minutes: i32, from: (u32, u32), to: (u32, u32)) -> bool {
    let from_minutes = from.0 as i32 * 60 + from.1 as i32;
    let to_minutes = to.0 as i32 * 60 + to.1 as i32;
    if from_minutes == to_minutes {
        // Zero-length window: nothing is ever quiet.
        return false;
    }
    if from_minutes < to_minutes {
        // same-day range, e.g. 13:00-15:00
        now_minutes >= from_minutes && now_minutes < to_minutes
    } else {
        // overnight range, e.g. 22:00-07:00
        now_minutes >= from_minutes || now_minutes < to_minutes
    }
}

fn after_quiet(prefs: &crate::db::NotificationPrefs) -> Option<String> {
    let to = prefs.quiet_to.as_deref().and_then(parse_hhmm)?;
    let now = Local::now();
    let now_minutes = now.hour() as i32 * 60 + now.minute() as i32;
    let from_minutes = prefs
        .quiet_from
        .as_deref()
        .and_then(parse_hhmm)
        .map(|(h, m)| h as i32 * 60 + m as i32)
        .unwrap_or(0);
    let to_minutes = to.0 as i32 * 60 + to.1 as i32;

    let target = if from_minutes < to_minutes {
        Some(to_minutes)
    } else if now_minutes >= from_minutes {
        // Quiet started earlier today, ends tomorrow morning.
        Some(to_minutes + 24 * 60)
    } else if now_minutes < to_minutes {
        // We're past midnight, the window ends today.
        Some(to_minutes)
    } else {
        None
    }?;

    let mut target_day = now.date_naive();
    if target >= 24 * 60 {
        target_day = target_day + chrono::Duration::days(1);
    }
    let target_minutes = target % (24 * 60);
    let hour = (target_minutes / 60) as u32;
    let minute = (target_minutes % 60) as u32;
    let naive = target_day
        .and_hms_opt(hour, minute, 0)?
        .and_local_timezone(Local)
        .single()?;
    Some(
        naive
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Secs, true),
    )
}

fn parse_hhmm(raw: &str) -> Option<(u32, u32)> {
    let (hour_part, minute_part) = raw.split_once(':')?;
    let hour = hour_part.parse().ok()?;
    let minute = minute_part.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

fn send_native_toast(title: &str, body: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use winrt_notification::Toast;
        Toast::new(Toast::POWERSHELL_APP_ID)
            .title(title)
            .text1(body)
            .show()
            .map_err(|error| format!("{error:?}"))?;
        return Ok(());
    }
    #[cfg(not(target_os = "windows"))]
    {
        // On non-Windows builds (theoretical cross-dev builds) we don't have
        // a desktop notification backend. Return Ok so the worker doesn't
        // mark the row as failed; the user will still see the reminder next
        // launch when they check the Tasks list.
        let _ = (title, body);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: i32, minute: i32) -> i32 {
        hour * 60 + minute
    }

    #[test]
    fn same_day_window() {
        let window = ((13, 0), (15, 0));
        assert!(!in_window(at(12, 59), window.0, window.1));
        assert!(in_window(at(13, 0), window.0, window.1)); // inclusive start
        assert!(in_window(at(14, 30), window.0, window.1));
        assert!(!in_window(at(15, 0), window.0, window.1)); // exclusive end
    }

    #[test]
    fn overnight_window_covers_both_sides_of_midnight() {
        let window = ((22, 0), (7, 0));
        assert!(in_window(at(23, 30), window.0, window.1));
        assert!(in_window(at(0, 30), window.0, window.1));
        assert!(in_window(at(6, 59), window.0, window.1));
        assert!(!in_window(at(7, 0), window.0, window.1));
        assert!(!in_window(at(12, 0), window.0, window.1));
        assert!(!in_window(at(21, 59), window.0, window.1));
    }

    #[test]
    fn zero_length_window_is_never_quiet() {
        assert!(!in_window(at(0, 0), (9, 0), (9, 0)));
        assert!(!in_window(at(9, 0), (9, 0), (9, 0)));
    }

    #[test]
    fn parses_valid_and_rejects_invalid_times() {
        assert_eq!(parse_hhmm("07:05"), Some((7, 5)));
        assert_eq!(parse_hhmm("00:00"), Some((0, 0)));
        assert_eq!(parse_hhmm("23:59"), Some((23, 59)));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("12:60"), None);
        assert_eq!(parse_hhmm("nonsense"), None);
        assert_eq!(parse_hhmm("1200"), None);
    }
}
