//! Cronjob-friendly CLI trainer for `showtimes-predictor`.
//!
//! Connects read-only to PostgreSQL, extracts leak-free release and per-role duration rows from
//! `events`, fits a `STMP` v2 model in pure Rust, evaluates it against the hierarchical median
//! baseline, and atomically writes the output file when it beats (or matches) the baseline.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::ExitCode,
};

use jiff::{Timestamp, tz::TimeZone};
use showtimes_predictor::{FitOptions, ReleaseRow, RoleRow, evaluate, fit_model};
use sqlx::{Postgres, Row, postgres::PgPoolOptions};
use uuid::Uuid;

struct Args {
    database_url: String,
    out: PathBuf,
    snapshot_at_schedule: bool,
    l2: f64,
    half_life_days: f64,
    min_rows: usize,
    force: bool,
    dry_run: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut database_url = std::env::var("DATABASE_URL").ok();
    let mut out: Option<PathBuf> = None;
    let mut snapshot_at_schedule = true;
    let mut l2 = 3.0;
    let mut half_life_days = 60.0;
    let mut min_rows = 40usize;
    let mut force = false;
    let mut dry_run = false;

    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--database-url" => {
                database_url = Some(iter.next().ok_or("missing --database-url value")?)
            }
            "--out" => out = Some(PathBuf::from(iter.next().ok_or("missing --out value")?)),
            "--snapshot-mode" => {
                match iter.next().ok_or("missing --snapshot-mode value")?.as_str() {
                    "at_schedule" => snapshot_at_schedule = true,
                    "before_release" => snapshot_at_schedule = false,
                    other => {
                        return Err(format!(
                            "invalid --snapshot-mode `{other}` (use at_schedule or before_release)"
                        ));
                    }
                }
            }
            "--l2" => {
                l2 = iter
                    .next()
                    .ok_or("missing --l2 value")?
                    .parse()
                    .map_err(|_| "invalid --l2 number")?;
            }
            "--half-life-days" => {
                half_life_days = iter
                    .next()
                    .ok_or("missing --half-life-days value")?
                    .parse()
                    .map_err(|_| "invalid --half-life-days number")?;
            }
            "--min-rows" => {
                min_rows = iter
                    .next()
                    .ok_or("missing --min-rows value")?
                    .parse()
                    .map_err(|_| "invalid --min-rows integer")?;
            }
            "--force" => force = true,
            "--dry-run" => dry_run = true,
            "--help" | "-h" => {
                return Err(
                    "Usage: showtimes-predictor --out <model.stmp> [--database-url <url>] \
                     [--snapshot-mode at_schedule|before_release] [--l2 3.0] [--half-life-days 60] \
                     [--min-rows 40] [--force] [--dry-run]"
                        .to_string(),
                );
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    Ok(Args {
        database_url: database_url.ok_or("provide --database-url or set DATABASE_URL")?,
        out: out.ok_or("provide --out <path/to/model.stmp>")?,
        snapshot_at_schedule,
        l2,
        half_life_days,
        min_rows,
        force,
        dry_run,
    })
}

fn uuid_to_ulid_string(id: Uuid) -> String {
    let mut chars = [0u8; 26];
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut value = u128::from_be_bytes(*id.as_bytes());
    for i in (0..26).rev() {
        chars[i] = ALPHABET[(value & 0x1F) as usize];
        value >>= 5;
    }
    String::from_utf8(chars.to_vec()).unwrap()
}

fn parse_ts(text: &str) -> Option<Timestamp> {
    text.parse::<Timestamp>().ok()
}

struct RoleEv {
    role: String,
    finished: bool,
    user_id: Option<String>,
    at_unix: i64,
}

struct DelayEv {
    has_reason: bool,
    at_unix: i64,
}

fn median_slice(vals: &[f64]) -> f64 {
    let mut copy = vals.to_vec();
    copy.sort_by(f64::total_cmp);
    let mid = copy.len() / 2;
    if copy.len().is_multiple_of(2) {
        0.5 * (copy[mid - 1] + copy[mid])
    } else {
        copy[mid]
    }
}

async fn extract(
    pool: &sqlx::Pool<Postgres>,
    snapshot_at_schedule: bool,
) -> Result<(Vec<ReleaseRow>, Vec<RoleRow>), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *tx)
        .await?;

    let rel_rows = sqlx::query(
        "WITH release_batches AS (
            SELECT e.batch_id, e.project_id,
                   count(*) FILTER (
                       WHERE e.change_type = 'progress_release_changed'
                         AND (e.data->>'released')::boolean IS TRUE
                   ) AS batch_size
            FROM events e
            WHERE e.kind = 'project_changed' AND e.batch_id IS NOT NULL
            GROUP BY e.batch_id, e.project_id
        )
        SELECT
            e.project_id,
            e.server_id,
            extract(epoch FROM e.timestamp)::bigint AS released_unix,
            (e.data->>'number')::bigint AS number,
            (e.data->>'scheduled_at') AS scheduled_text,
            coalesce(rb.batch_size, 1) AS batch_size,
            coalesce(p.kind, 'unknown') AS project_kind,
            EXISTS (SELECT 1 FROM collab_sync_projects csp WHERE csp.project_id = e.project_id) AS is_collab,
            coalesce((SELECT count(*) FROM project_roles pr WHERE pr.project_id = e.project_id), 0) AS roles_total
        FROM events e
        LEFT JOIN projects p ON p.id = e.project_id
        LEFT JOIN release_batches rb ON rb.batch_id = e.batch_id AND rb.project_id = e.project_id
        WHERE e.kind = 'project_changed'
          AND e.change_type = 'progress_release_changed'
          AND (e.data->>'released')::boolean IS TRUE
          AND e.data->>'scheduled_at' IS NOT NULL
        ORDER BY e.timestamp ASC",
    )
    .fetch_all(&mut *tx)
    .await?;

    if rel_rows.is_empty() {
        tx.rollback().await?;
        return Ok((Vec::new(), Vec::new()));
    }

    let role_ev_rows = sqlx::query(
        "SELECT
            e.project_id,
            (e.data->>'number')::bigint AS number,
            e.data->>'role' AS role,
            coalesce((e.data->>'finished')::boolean, false) AS finished,
            e.data->>'user' AS user_id,
            extract(epoch FROM e.timestamp)::bigint AS at_unix
        FROM events e
        WHERE e.kind = 'project_changed'
          AND e.change_type = 'progress_role_changed'
          AND e.project_id IS NOT NULL
        ORDER BY e.timestamp ASC",
    )
    .fetch_all(&mut *tx)
    .await?;

    let delay_ev_rows = sqlx::query(
        "SELECT
            e.project_id,
            (e.data->>'number')::bigint AS number,
            (e.data->>'new_reason') IS NOT NULL AS has_reason,
            extract(epoch FROM e.timestamp)::bigint AS at_unix
        FROM events e
        WHERE e.kind = 'project_changed'
          AND e.change_type = 'progress_delay_changed'
          AND e.project_id IS NOT NULL
        ORDER BY e.timestamp ASC",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;

    let mut role_by_item: HashMap<(String, u64), Vec<RoleEv>> = HashMap::new();
    for r in role_ev_rows {
        let Some(prj) = r.try_get::<Option<Uuid>, _>("project_id")? else {
            continue;
        };
        let num = r.try_get::<i64, _>("number")?.max(0) as u64;
        let role = r.try_get::<String, _>("role")?;
        let finished = r.try_get::<bool, _>("finished")?;
        let user_id = r.try_get::<Option<String>, _>("user_id")?;
        let at_unix = r.try_get::<i64, _>("at_unix")?;
        role_by_item
            .entry((uuid_to_ulid_string(prj), num))
            .or_default()
            .push(RoleEv {
                role,
                finished,
                user_id,
                at_unix,
            });
    }

    let mut delay_by_item: HashMap<(String, u64), Vec<DelayEv>> = HashMap::new();
    for r in delay_ev_rows {
        let Some(prj) = r.try_get::<Option<Uuid>, _>("project_id")? else {
            continue;
        };
        let num = r.try_get::<i64, _>("number")?.max(0) as u64;
        let has_reason = r.try_get::<bool, _>("has_reason")?;
        let at_unix = r.try_get::<i64, _>("at_unix")?;
        delay_by_item
            .entry((uuid_to_ulid_string(prj), num))
            .or_default()
            .push(DelayEv {
                has_reason,
                at_unix,
            });
    }

    let mut releases = Vec::with_capacity(rel_rows.len());
    let mut role_rows = Vec::new();
    let mut project_lags: HashMap<String, Vec<f64>> = HashMap::new();
    let mut open_by_server: HashMap<String, HashSet<(String, u64)>> = HashMap::new();

    for r in rel_rows {
        let Some(prj_uuid) = r.try_get::<Option<Uuid>, _>("project_id")? else {
            continue;
        };
        let Some(srv_uuid) = r.try_get::<Option<Uuid>, _>("server_id")? else {
            continue;
        };
        let scheduled_text = r.try_get::<String, _>("scheduled_text")?;
        let Some(sched_ts) = parse_ts(&scheduled_text) else {
            continue;
        };
        let scheduled_unix = sched_ts.as_second();
        let released_unix = r.try_get::<i64, _>("released_unix")?;
        let lag_hours = (released_unix - scheduled_unix) as f64 / 3600.0;
        let number = r.try_get::<i64, _>("number")?.max(0) as u64;
        let batch_size = r.try_get::<i64, _>("batch_size")?;
        let is_batch_drop = batch_size >= 4;
        let project_kind = r.try_get::<String, _>("project_kind")?;
        let is_collab = r.try_get::<bool, _>("is_collab")?;
        let raw_roles_total = r.try_get::<i64, _>("roles_total")?.max(0) as usize;

        let project_id = uuid_to_ulid_string(prj_uuid);
        let server_id = uuid_to_ulid_string(srv_uuid);
        let key = (project_id.clone(), number);
        let snapshot_unix = if snapshot_at_schedule {
            scheduled_unix
        } else {
            released_unix - 1
        };

        let mut roles_done = 0usize;
        let mut last_role_unix: Option<i64> = None;
        if let Some(evs) = role_by_item.get(&key) {
            let mut latest: HashMap<&str, bool> = HashMap::new();
            for ev in evs.iter().filter(|e| e.at_unix <= snapshot_unix) {
                latest.insert(&ev.role, ev.finished);
                if ev.finished {
                    last_role_unix = Some(last_role_unix.map_or(ev.at_unix, |m| m.max(ev.at_unix)));
                }
            }
            roles_done = latest.values().filter(|&&done| done).count();

            // Per-role step durations (non-batch items only)
            if !is_batch_drop {
                let mut seen_roles: HashSet<&str> = HashSet::new();
                let mut prev_unix = scheduled_unix;
                for ev in evs {
                    if !ev.finished || !seen_roles.insert(&ev.role) {
                        continue;
                    }
                    if ev.at_unix > released_unix + 300 {
                        continue;
                    }
                    let step_h = (ev.at_unix - prev_unix).max(0) as f64 / 3600.0;
                    prev_unix = prev_unix.max(ev.at_unix);
                    if (0.01..=24.0 * 21.0).contains(&step_h) {
                        role_rows.push(RoleRow {
                            project_id: project_id.clone(),
                            server_id: server_id.clone(),
                            project_kind: project_kind.clone(),
                            number,
                            role: ev.role.clone(),
                            user_id: ev.user_id.clone(),
                            duration_hours: step_h,
                        });
                    }
                }
            }
        }

        let has_delay_reason = delay_by_item
            .get(&key)
            .and_then(|evs| evs.iter().rev().find(|e| e.at_unix <= snapshot_unix))
            .is_some_and(|e| e.has_reason);

        let server_open = open_by_server.entry(server_id.clone()).or_default();
        let server_workload = server_open.len().max(1) as f64;
        server_open.remove(&key);

        let prev_list = project_lags.get(&project_id);
        let prev_lag_hours = prev_list.and_then(|l| l.last().copied());
        let prev_med_3_hours = prev_list.and_then(|l| {
            if l.is_empty() {
                None
            } else {
                let start = l.len().saturating_sub(3);
                Some(median_slice(&l[start..]))
            }
        });
        if !is_batch_drop && (0.0..=24.0 * 30.0).contains(&lag_hours) {
            project_lags
                .entry(project_id.clone())
                .or_default()
                .push(lag_hours);
        }

        let dt = TimeZone::UTC.to_datetime(sched_ts);
        releases.push(ReleaseRow {
            project_id,
            server_id,
            project_kind,
            number,
            scheduled_unix,
            lag_hours,
            is_batch_drop,
            is_collab,
            scheduled_dow: dt.weekday().to_monday_zero_offset() as u8,
            scheduled_hour: dt.hour() as u8,
            scheduled_month: dt.month() as u8,
            scheduled_day: dt.day() as u8,
            roles_total: raw_roles_total.max(roles_done).max(1),
            roles_done,
            time_since_last_role_h: last_role_unix
                .filter(|&u| snapshot_unix >= u)
                .map(|u| (snapshot_unix - u) as f64 / 3600.0),
            has_delay_reason,
            server_workload,
            prev_lag_hours,
            prev_med_3_hours,
        });
    }

    Ok((releases, role_rows))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("stmp.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&args.database_url)
        .await?;
    let (mut releases, roles) = extract(&pool, args.snapshot_at_schedule).await?;
    pool.close().await;

    releases.retain(|r| !r.is_batch_drop && r.lag_hours > 0.0 && r.lag_hours <= 24.0 * 30.0);
    releases.sort_by_key(|r| r.scheduled_unix);

    if releases.len() < args.min_rows {
        println!(
            "Skipping training: found {} valid release rows (need at least {})",
            releases.len(),
            args.min_rows
        );
        return Ok(());
    }

    let train_end = (releases.len() as f64 * 0.70) as usize;
    let calib_end = (releases.len() as f64 * 0.85) as usize;
    let train_slice = &releases[..train_end];
    let calib_slice = &releases[train_end..calib_end];
    let test_slice = &releases[calib_end..];

    let train_keys: HashSet<(&str, u64)> = train_slice
        .iter()
        .map(|r| (r.project_id.as_str(), r.number))
        .collect();
    let train_roles: Vec<RoleRow> = roles
        .into_iter()
        .filter(|r| train_keys.contains(&(r.project_id.as_str(), r.number)))
        .collect();

    let model = fit_model(
        train_slice,
        &train_roles,
        calib_slice,
        FitOptions {
            l2: args.l2,
            half_life_days: args.half_life_days,
        },
    );
    let eval = evaluate(&model, &releases[..calib_end], test_slice);
    println!(
        "Split: train={} calib={} test={} | role_steps={}",
        train_slice.len(),
        calib_slice.len(),
        test_slice.len(),
        train_roles.len()
    );
    println!(
        "Baseline MAE: {:.2}h | Model P50 MAE: {:.2}h | P25-P80 coverage: {:.1}%",
        eval.baseline_mae,
        eval.model_mae,
        eval.interval_coverage * 100.0
    );

    if !args.force && eval.model_mae > eval.baseline_mae * 1.02 {
        println!(
            "New model did not beat baseline; keeping existing file (use --force to override)"
        );
        return Ok(());
    }

    let bytes = model.to_stmp()?;
    if args.dry_run {
        println!(
            "Dry run: would write {} bytes to {}",
            bytes.len(),
            args.out.display()
        );
    } else {
        write_atomic(&args.out, &bytes)?;
        println!(
            "Wrote {} bytes ({} samples, {} projects) -> {}",
            bytes.len(),
            model.sample_count(),
            model.project_count(),
            args.out.display()
        );
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = run(args).await {
        eprintln!("showtimes-predictor failed: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
