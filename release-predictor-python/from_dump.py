"""Generate synthetic release + role histories shaped by a real `mongodump --archive`.

Reads ONLY the `showtimesdatas` collection (skipping login/admin collections completely) and
anonymizes all server, project, and user IDs before writing CSVs. Because the legacy dump
does not store `released_at` timestamps, real topology (servers, projects, role keys, item
counts, airtimes, collab flags, delay flags, and server workload) is preserved while only the
release lag and per-role completion durations are synthesized.
"""

from __future__ import annotations

import argparse
import hashlib
import math
import struct
from collections import Counter
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

import numpy as np
import pandas as pd

from synthetic import ROLE_PROFILES, EmpiricalPriors, Scenario, apply_scenario

ARCHIVE_START = struct.pack("<I", 0x8199E26D)
ARCHIVE_SEPARATOR = b"\xff\xff\xff\xff"


def _read_bson_doc(buf: memoryview, pos: int, is_array: bool = False) -> tuple[Any, int]:
    """Minimal BSON reader matching `showtimes/src/import/bson.rs`."""
    length = struct.unpack_from("<i", buf, pos)[0]
    if length < 5:
        raise ValueError(f"Invalid BSON document length: {length}")
    end = pos + length
    cur = pos + 4
    out: Any = [] if is_array else {}
    while cur < end - 1:
        kind = buf[cur]
        cur += 1
        nul = bytes(buf[cur:end]).index(0)
        name = bytes(buf[cur : cur + nul]).decode("utf-8", errors="replace")
        cur += nul + 1
        if kind == 0x01:  # double
            val = struct.unpack_from("<d", buf, cur)[0]
            cur += 8
            if math.isfinite(val) and val.is_integer() and abs(val) < (1 << 53):
                val = int(val)
        elif kind == 0x02:  # utf8 string
            slen = struct.unpack_from("<i", buf, cur)[0]
            cur += 4
            val = bytes(buf[cur : cur + slen - 1]).decode("utf-8", errors="replace")
            cur += slen
        elif kind == 0x03:  # embedded doc
            val, cur = _read_bson_doc(buf, cur, is_array=False)
        elif kind == 0x04:  # array
            val, cur = _read_bson_doc(buf, cur, is_array=True)
        elif kind == 0x07:  # ObjectId
            val = bytes(buf[cur : cur + 12]).hex()
            cur += 12
        elif kind == 0x08:  # bool
            val = buf[cur] != 0
            cur += 1
        elif kind in (0x06, 0x0A):  # undefined / null
            val = None
        elif kind == 0x10:  # int32
            val = struct.unpack_from("<i", buf, cur)[0]
            cur += 4
        elif kind in (0x09, 0x12):  # UTC datetime / int64
            val = struct.unpack_from("<q", buf, cur)[0]
            cur += 8
        elif kind == 0x05:  # binary (skip safely)
            blen = struct.unpack_from("<i", buf, cur)[0]
            cur += 5 + blen
        elif kind == 0x0B:  # regex
            n1 = bytes(buf[cur:end]).index(0)
            cur += n1 + 1
            n2 = bytes(buf[cur:end]).index(0)
            cur += n2 + 1
        elif kind == 0x11:  # timestamp
            val = struct.unpack_from("<Q", buf, cur)[0]
            cur += 8
        elif kind == 0x13:  # decimal128
            cur += 16
            val = None
        else:
            raise ValueError(f"Unsupported BSON type: {kind:#04x}")

        if is_array:
            out.append(val)
        else:
            out[name] = val
    return out, end


def _skip_bson_doc(buf: memoryview, pos: int) -> int:
    length = struct.unpack_from("<i", buf, pos)[0]
    if length < 5:
        raise ValueError(f"Invalid BSON document length: {length}")
    return pos + length


def read_showtimes_archive(path: Path, collection: str = "showtimesdatas") -> list[dict[str, Any]]:
    """Stream ONLY `collection` from a `mongodump --archive` file, skipping everything else."""
    data = memoryview(path.read_bytes())
    if bytes(data[:4]) != ARCHIVE_START:
        raise ValueError("Not an uncompressed mongodump --archive file")
    pos = 4
    while bytes(data[pos : pos + 4]) != ARCHIVE_SEPARATOR:
        pos = _skip_bson_doc(data, pos)
    pos += 4

    docs: list[dict[str, Any]] = []
    while pos < len(data):
        header, pos = _read_bson_doc(data, pos)
        wanted = header.get("collection") == collection
        while bytes(data[pos : pos + 4]) != ARCHIVE_SEPARATOR:
            if wanted:
                doc, pos = _read_bson_doc(data, pos)
                docs.append(doc)
            else:
                pos = _skip_bson_doc(data, pos)
        pos += 4
    return docs


def _anon(prefix: str, raw: object) -> str:
    digest = hashlib.blake2b(str(raw).encode("utf-8"), digest_size=6).hexdigest()
    return f"{prefix}_{digest}"


def _role_list(assignments: dict[str, Any]) -> list[tuple[str, str | None]]:
    roles: list[tuple[str, str | None]] = []
    for key, val in assignments.items():
        if key == "custom":
            continue
        if isinstance(val, dict):
            uid = _anon("usr", val["id"]) if val.get("id") else None
            roles.append((str(key).upper(), uid))
        else:
            roles.append((str(key).upper(), None))
    for item in assignments.get("custom") or ():
        if isinstance(item, dict) and item.get("key"):
            person = item.get("person")
            uid = _anon("usr", person["id"]) if isinstance(person, dict) and person.get("id") else None
            roles.append((str(item["key"]).upper(), uid))
    return roles or [("TL", None), ("QC", None)]


def _infer_kind(project: dict[str, Any], role_keys: set[str], count: int) -> str:
    if count <= 1:
        return "movies"
    if "RD" in role_keys or "CL" in role_keys:
        return "manga"
    if "PRG" in role_keys:
        return "games"
    if "ENC" not in role_keys and "TM" not in role_keys and "PR" in role_keys:
        return "light_novel"
    return "series"


def generate_from_dump(
    archive_path: Path,
    *,
    scenario: Scenario = "baseline",
    seed: int = 42,
    max_projects: int | None = None,
) -> tuple[pd.DataFrame, pd.DataFrame, dict[str, Any]]:
    """Build anonymized synthetic release + role DataFrames shaped by real dump structure."""
    servers = read_showtimes_archive(archive_path)
    rng = np.random.default_rng(seed)
    priors, workload_mult, force_weekend = apply_scenario(EmpiricalPriors(), scenario)

    default_share_map = {
        role_key: share
        for profile in ROLE_PROFILES.values()
        for role_key, share in profile
    }

    release_rows: list[dict[str, object]] = []
    role_rows: list[dict[str, object]] = []
    kind_counts: Counter[str] = Counter()
    role_counts: Counter[str] = Counter()
    total_servers = 0
    total_projects = 0
    real_delay_hits = 0
    real_items = 0
    event_counter = 0

    for srv in servers:
        anime_list = srv.get("anime") or []
        if not anime_list:
            continue
        total_servers += 1
        server_id = _anon("srv", srv.get("id") or srv.get("_id"))
        server_effect = float(rng.normal(0.0, 0.45))

        # Approximate real server workload from number of incomplete projects in the dump
        open_projects = sum(
            1
            for p in anime_list
            if any(not ep.get("is_done") for ep in (p.get("status") or []))
        )
        base_workload = max(1, open_projects)

        for proj in anime_list:
            if max_projects is not None and total_projects >= max_projects:
                break
            status_list = proj.get("status") or []
            if not status_list:
                continue
            total_projects += 1
            project_id = _anon("prj", f"{server_id}:{proj.get('id')}")
            roles = _role_list(proj.get("assignments") or {})
            role_keys = {k for k, _ in roles}
            kind = _infer_kind(proj, role_keys, len(status_list))
            kind_counts[kind] += 1
            for rk, _ in roles:
                role_counts[rk] += 1

            is_collab = int(bool(proj.get("kolaborasi")))
            project_effect = float(rng.normal(0.0, 0.35))
            role_speeds = {rk: float(rng.lognormal(0.0, 0.25)) for rk, _ in roles}
            if scenario == "qc_bottleneck" and "QC" in role_speeds:
                role_speeds["QC"] *= 2.5

            # Deduplicate episode numbers (legacy data occasionally has duplicates)
            seen_nums: set[int] = set()
            episodes = []
            for ep in status_list:
                num = ep.get("episode")
                if isinstance(num, int) and num >= 0 and num not in seen_nums:
                    seen_nums.add(num)
                    episodes.append(ep)
            episodes.sort(key=lambda e: int(e["episode"]))

            prev_lags: list[float] = []
            prev_eps = 0.0
            last_valid_sched: datetime | None = None

            for idx, ep in enumerate(episodes):
                real_items += 1
                num = int(ep["episode"])
                airtime = ep.get("airtime")
                if isinstance(airtime, (int, float)) and airtime > 0:
                    sched = datetime.fromtimestamp(float(airtime), tz=UTC)
                    last_valid_sched = sched
                elif last_valid_sched is not None:
                    sched = last_valid_sched + timedelta(days=7)
                    last_valid_sched = sched
                else:
                    # Fallback anchor if legacy project never had an airtime
                    sched = datetime(2026, 1, 1, 12, 0, tzinfo=UTC) + timedelta(days=7 * idx)
                    last_valid_sched = sched

                if force_weekend and sched.weekday() < 5:
                    sched += timedelta(days=(5 - sched.weekday()))

                real_delay = bool((ep.get("delay_reason") or "").strip())
                if real_delay:
                    real_delay_hits += 1
                has_delay = int(real_delay or (rng.random() < priors.delay_prob))

                workload = max(1, int(round(base_workload * workload_mult)))
                is_weekend = int(sched.weekday() >= 5)
                roles_total = max(len(roles), 1)

                # Count real partial progress when available
                prog = ep.get("progress") or {}
                done_count = sum(1 for k, v in prog.items() if k != "custom" and v is True)
                done_count += sum(1 for c in (prog.get("custom") or []) if isinstance(c, dict) and c.get("is_done") is True)
                roles_done = min(done_count, max(roles_total - 1, 0)) if not ep.get("is_done") else int(rng.integers(0, roles_total))

                mu = (
                    priors.log_mu
                    + server_effect
                    + project_effect
                    + priors.collab_log_boost * is_collab
                    + priors.workload_slope * math.log1p(workload)
                    + priors.weekend_log_boost * is_weekend
                    + priors.delay_log_boost * has_delay
                    - 0.30 * (roles_done / roles_total)
                )
                if idx in (0, len(episodes) - 1) and len(episodes) > 1:
                    mu += 0.15

                shock = float(rng.normal(0.0, priors.log_sigma))
                eps = priors.ar1_rho * prev_eps + math.sqrt(1.0 - priors.ar1_rho**2) * shock
                prev_eps = eps
                lag_hours = float(np.expm1(np.clip(mu + eps, 0.1, math.log1p(24 * 28))))

                if rng.random() < 0.015:
                    lag_hours *= float(rng.uniform(2.0, 3.5))

                # Split synthetic lag across the project's ACTUAL role list
                raw_shares = np.array(
                    [
                        default_share_map.get(rk, 0.12) * role_speeds[rk] * float(rng.lognormal(0.0, 0.3))
                        for rk, _ in roles
                    ],
                    dtype=float,
                )
                shares = raw_shares / raw_shares.sum()
                elapsed = 0.0
                for (rk, uid), share in zip(roles, shares, strict=True):
                    dur = max(0.05, lag_hours * float(share))
                    elapsed += dur
                    role_rows.append(
                        {
                            "project_id": project_id,
                            "server_id": server_id,
                            "project_kind": kind,
                            "number": num,
                            "role": rk,
                            "user_id": uid,
                            "duration_hours": round(dur, 3),
                            "since_schedule_hours": round(elapsed, 3),
                        }
                    )

                event_counter += 1
                released_at = sched + timedelta(hours=lag_hours)
                release_rows.append(
                    {
                        "event_id": f"dmp_{event_counter:06d}",
                        "project_id": project_id,
                        "server_id": server_id,
                        "project_kind": kind,
                        "number": num,
                        "scheduled_at": sched.isoformat(),
                        "released_at": released_at.isoformat(),
                        "lag_hours": round(lag_hours, 3),
                        "batch_size": 1,
                        "is_batch_drop": False,
                        "is_collab": is_collab,
                        "scheduled_dow": int(sched.weekday()),
                        "scheduled_hour": int(sched.hour),
                        "roles_total": roles_total,
                        "roles_done": roles_done,
                        "progress_ratio": roles_done / roles_total,
                        "time_since_last_role_h": round(lag_hours * 0.25, 2) if roles_done > 0 else np.nan,
                        "has_delay_reason": has_delay,
                        "server_workload": workload,
                        "prev_lag_1": round(prev_lags[-1], 3) if prev_lags else np.nan,
                        "prev_med_3": round(float(np.median(prev_lags[-3:])), 3) if prev_lags else np.nan,
                        "is_synthetic": 1,
                    }
                )
                prev_lags.append(lag_hours)

    summary = {
        "servers": total_servers,
        "projects": total_projects,
        "items": len(release_rows),
        "role_steps": len(role_rows),
        "real_delay_rate": round(real_delay_hits / max(real_items, 1), 4),
        "kinds": dict(kind_counts.most_common()),
        "top_roles": dict(role_counts.most_common(12)),
    }
    return pd.DataFrame(release_rows), pd.DataFrame(role_rows), summary


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate anonymized synthetic dataset from a mongodump archive")
    parser.add_argument("--archive", type=Path, required=True, help="Path to full-*.archive")
    parser.add_argument("--out", type=Path, default=Path("../_dumps/synth_releases.csv"))
    parser.add_argument("--roles-out", type=Path, default=Path("../_dumps/synth_roles.csv"))
    parser.add_argument(
        "--scenario",
        choices=("baseline", "workload_surge", "qc_bottleneck", "weekend_shift", "heavy_tail_delays"),
        default="baseline",
    )
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--max-projects", type=int, help="Optional cap for faster experiments")
    args = parser.parse_args()

    releases_df, roles_df, summary = generate_from_dump(
        args.archive,
        scenario=args.scenario,
        seed=args.seed,
        max_projects=args.max_projects,
    )
    args.out.parent.mkdir(parents=True, exist_ok=True)
    releases_df.to_csv(args.out, index=False)
    roles_df.to_csv(args.roles_out, index=False)
    print(f"Dump summary: {summary}")
    print(f"Wrote {len(releases_df)} releases -> {args.out}")
    print(f"Wrote {len(roles_df)} role rows -> {args.roles_out}")


if __name__ == "__main__":
    main()
