"""Read-only PostgreSQL extractor for release-time and per-role duration ML features.

Builds leak-free training rows from `showtimes-rs` events without modifying the database.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
from typing import Any

import numpy as np
import pandas as pd

RELEASE_EVENTS_SQL = """
WITH release_batches AS (
    SELECT
        e.batch_id,
        e.project_id,
        count(*) FILTER (
            WHERE e.change_type = 'progress_release_changed'
              AND (e.data->>'released')::boolean IS TRUE
        ) AS batch_size
    FROM events e
    WHERE e.kind = 'project_changed'
      AND e.batch_id IS NOT NULL
    GROUP BY e.batch_id, e.project_id
)
SELECT
    e.id::text AS event_id,
    e.project_id::text AS project_id,
    e.server_id::text AS server_id,
    e.batch_id::text AS batch_id,
    e.timestamp AS released_at,
    (e.data->>'number')::bigint AS number,
    (e.data->>'scheduled_at')::timestamptz AS scheduled_at,
    coalesce(rb.batch_size, 1) AS batch_size,
    coalesce(p.kind, 'unknown') AS project_kind,
    EXISTS (
        SELECT 1 FROM collab_sync_projects csp WHERE csp.project_id = e.project_id
    ) AS is_collab,
    coalesce(
        (SELECT count(*) FROM project_roles pr WHERE pr.project_id = e.project_id),
        0
    ) AS roles_total
FROM events e
LEFT JOIN projects p ON p.id = e.project_id
LEFT JOIN release_batches rb ON rb.batch_id = e.batch_id AND rb.project_id = e.project_id
WHERE e.kind = 'project_changed'
  AND e.change_type = 'progress_release_changed'
  AND (e.data->>'released')::boolean IS TRUE
  AND e.data->>'scheduled_at' IS NOT NULL
ORDER BY e.timestamp ASC
"""

ROLE_EVENTS_SQL = """
SELECT
    e.project_id::text AS project_id,
    e.server_id::text AS server_id,
    (e.data->>'number')::bigint AS number,
    e.data->>'role' AS role,
    (e.data->>'finished')::boolean AS finished,
    e.data->>'user' AS user_id,
    e.timestamp AS event_at
FROM events e
WHERE e.kind = 'project_changed'
  AND e.change_type = 'progress_role_changed'
ORDER BY e.timestamp ASC
"""

DELAY_EVENTS_SQL = """
SELECT
    e.project_id::text AS project_id,
    (e.data->>'number')::bigint AS number,
    (e.data->>'new_reason') IS NOT NULL AS has_delay_reason,
    e.timestamp AS event_at
FROM events e
WHERE e.kind = 'project_changed'
  AND e.change_type = 'progress_delay_changed'
ORDER BY e.timestamp ASC
"""


def _build_role_durations(
    releases: pd.DataFrame,
    role_events: pd.DataFrame,
) -> pd.DataFrame:
    """Compute step durations per completed role (`role_done_at - prev_role_or_scheduled_at`)."""
    if role_events.empty or releases.empty:
        return pd.DataFrame()

    meta_by_item = {
        (rec.project_id, int(rec.number)): (
            str(rec.server_id),
            str(rec.project_kind),
            pd.Timestamp(rec.scheduled_at),
            pd.Timestamp(rec.released_at),
            bool(int(rec.batch_size) >= 4),
        )
        for rec in releases.itertuples(index=False)
    }

    rows: list[dict[str, Any]] = []
    done_only = role_events.loc[role_events["finished"].astype(bool)].sort_values("event_at")
    for key, grp in done_only.groupby(["project_id", "number"]):
        meta = meta_by_item.get((key[0], int(key[1])))
        if meta is None:
            continue
        server_id, project_kind, scheduled_at, released_at, is_batch = meta
        if is_batch:
            continue

        # Keep first completion per role (ignore repeated toggles)
        first_done = grp.drop_duplicates(subset=["role"], keep="first").sort_values("event_at")
        prev_at = scheduled_at
        for ev in first_done.itertuples(index=False):
            ev_at = pd.Timestamp(ev.event_at)
            if ev_at > released_at + pd.Timedelta(minutes=5):
                continue
            step_h = max(0.0, (ev_at - prev_at).total_seconds() / 3600.0)
            since_sched_h = max(0.0, (ev_at - scheduled_at).total_seconds() / 3600.0)
            prev_at = max(prev_at, ev_at)
            if 0.01 <= step_h <= 24 * 21:
                rows.append(
                    {
                        "project_id": key[0],
                        "server_id": server_id,
                        "project_kind": project_kind,
                        "number": int(key[1]),
                        "role": str(ev.role),
                        "user_id": ev.user_id if pd.notna(ev.user_id) else None,
                        "duration_hours": step_h,
                        "since_schedule_hours": since_sched_h,
                    }
                )

    return pd.DataFrame(rows)


def _snapshot_features(
    releases: pd.DataFrame,
    role_events: pd.DataFrame,
    delay_events: pd.DataFrame,
    snapshot_mode: str = "before_release",
) -> pd.DataFrame:
    """Build leak-free features strictly using events before `snapshot_at`."""
    rows: list[dict[str, Any]] = []
    project_lags: dict[str, list[float]] = {}

    role_by_item = {
        key: grp.sort_values("event_at")
        for key, grp in role_events.groupby(["project_id", "number"])
    }
    delay_by_item = {
        key: grp.sort_values("event_at")
        for key, grp in delay_events.groupby(["project_id", "number"])
    }
    open_items_by_server: dict[str, set[tuple[str, int]]] = {}

    for rec in releases.itertuples(index=False):
        released_at = pd.Timestamp(rec.released_at)
        scheduled_at = pd.Timestamp(rec.scheduled_at)
        lag_hours = (released_at - scheduled_at).total_seconds() / 3600.0
        snapshot_at = scheduled_at if snapshot_mode == "at_schedule" else released_at - pd.Timedelta(seconds=1)

        key = (rec.project_id, int(rec.number))
        server_id = rec.server_id

        roles_done = 0
        last_role_at: pd.Timestamp | None = None
        if key in role_by_item:
            hist = role_by_item[key]
            hist = hist[hist["event_at"] <= snapshot_at]
            if not hist.empty:
                latest_by_role = hist.drop_duplicates(subset=["role"], keep="last")
                done_rows = latest_by_role[latest_by_role["finished"]]
                roles_done = len(done_rows)
                if not done_rows.empty:
                    last_role_at = pd.Timestamp(done_rows["event_at"].max())

        has_delay = False
        if key in delay_by_item:
            dhist = delay_by_item[key]
            dhist = dhist[dhist["event_at"] <= snapshot_at]
            if not dhist.empty:
                has_delay = bool(dhist.iloc[-1]["has_delay_reason"])

        roles_total = max(int(rec.roles_total), roles_done, 1)
        prev_list = project_lags.get(rec.project_id, [])
        prev_lag_1 = prev_list[-1] if prev_list else np.nan
        prev_med_3 = float(np.median(prev_list[-3:])) if prev_list else np.nan

        if last_role_at is not None and snapshot_at >= last_role_at:
            time_since_last_role_h = (snapshot_at - last_role_at).total_seconds() / 3600.0
        else:
            time_since_last_role_h = np.nan

        server_open = open_items_by_server.setdefault(server_id, set())
        workload = len(server_open)
        server_open.discard(key)

        is_batch_drop = int(rec.batch_size) >= 4
        if not is_batch_drop and 0.0 <= lag_hours <= 24 * 30:
            project_lags.setdefault(rec.project_id, []).append(lag_hours)

        rows.append(
            {
                "event_id": rec.event_id,
                "project_id": rec.project_id,
                "server_id": server_id,
                "project_kind": rec.project_kind,
                "number": int(rec.number),
                "scheduled_at": scheduled_at.isoformat(),
                "released_at": released_at.isoformat(),
                "lag_hours": lag_hours,
                "batch_size": int(rec.batch_size),
                "is_batch_drop": is_batch_drop,
                "is_collab": int(bool(rec.is_collab)),
                "scheduled_dow": int(scheduled_at.dayofweek),
                "scheduled_hour": int(scheduled_at.hour),
                "roles_total": roles_total,
                "roles_done": roles_done,
                "progress_ratio": roles_done / roles_total,
                "time_since_last_role_h": time_since_last_role_h,
                "has_delay_reason": int(has_delay),
                "server_workload": workload,
                "prev_lag_1": prev_lag_1,
                "prev_med_3": prev_med_3,
                "is_synthetic": 0,
            }
        )

    return pd.DataFrame(rows)


def extract_from_postgres(database_url: str, snapshot_mode: str = "before_release") -> tuple[pd.DataFrame, pd.DataFrame]:
    """Connect read-only to PostgreSQL and return `(releases_df, roles_df)`."""
    try:
        # pyrefly: ignore[missing-import]
        import psycopg
    except ImportError as exc:
        raise SystemExit("Install DB dependencies with: uv run --extra db ...") from exc

    with psycopg.connect(database_url) as conn:
        conn.read_only = True
        releases = pd.read_sql_query(RELEASE_EVENTS_SQL, conn)
        if releases.empty:
            return pd.DataFrame(), pd.DataFrame()
        role_events = pd.read_sql_query(ROLE_EVENTS_SQL, conn)
        delay_events = pd.read_sql_query(DELAY_EVENTS_SQL, conn)

    return (
        _snapshot_features(releases, role_events, delay_events, snapshot_mode=snapshot_mode),
        _build_role_durations(releases, role_events),
    )


def main() -> None:
    parser = argparse.ArgumentParser(description="Extract release-time and role-duration features from PostgreSQL")
    parser.add_argument("--database-url", default=os.environ.get("DATABASE_URL"), help="PostgreSQL URL")
    parser.add_argument(
        "--snapshot-mode",
        choices=("before_release", "at_schedule"),
        default="at_schedule",
        help="When to snapshot progress/delay features (default: at_schedule)",
    )
    parser.add_argument("--out", type=Path, required=True, help="Output CSV path for releases")
    parser.add_argument("--roles-out", type=Path, help="Optional output CSV path for per-role durations")
    args = parser.parse_args()

    if not args.database_url:
        raise SystemExit("Provide --database-url or set DATABASE_URL")

    releases_df, roles_df = extract_from_postgres(args.database_url, snapshot_mode=args.snapshot_mode)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    releases_df.to_csv(args.out, index=False)
    print(f"Wrote {len(releases_df)} release rows to {args.out}")

    roles_path = args.roles_out or args.out.with_name(f"{args.out.stem}_roles.csv")
    roles_df.to_csv(roles_path, index=False)
    print(f"Wrote {len(roles_df)} role-duration rows to {roles_path}")


if __name__ == "__main__":
    main()
