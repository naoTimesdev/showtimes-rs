"""Fit empirical stats from real data (or defaults) and generate synthetic release + role histories.

Supports counterfactual/extrapolation scenarios for stress-testing predictions beyond
historically observed regimes (workload surges, bottlenecks, weekend shifts, heavy tails).
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
from pathlib import Path
from typing import Literal

import numpy as np
import pandas as pd

Scenario = Literal["baseline", "workload_surge", "qc_bottleneck", "weekend_shift", "heavy_tail_delays"]

KIND_DEFAULTS: dict[str, tuple[float, float]] = {
    "series": (2.8, 0.7),       # median ~16h
    "movies": (3.9, 0.8),       # median ~49h
    "ova": (3.4, 0.75),         # median ~30h
    "manga": (3.2, 0.85),       # median ~25h
    "light_novel": (4.3, 0.9),  # median ~74h
    "games": (4.8, 1.0),        # median ~122h
    "visual_novel": (4.6, 0.95),
}

# Typical role order and relative time share of the total release lag per media kind
ROLE_PROFILES: dict[str, list[tuple[str, float]]] = {
    "series": [("TL", 0.30), ("TLC", 0.14), ("ENC", 0.10), ("ED", 0.10), ("TM", 0.08), ("TS", 0.14), ("QC", 0.14)],
    "movies": [("TL", 0.30), ("TLC", 0.14), ("ENC", 0.10), ("ED", 0.10), ("TM", 0.08), ("TS", 0.14), ("QC", 0.14)],
    "ova": [("TL", 0.30), ("TLC", 0.14), ("ENC", 0.10), ("ED", 0.10), ("TM", 0.08), ("TS", 0.14), ("QC", 0.14)],
    "manga": [("TL", 0.28), ("CL", 0.20), ("RD", 0.20), ("PR", 0.10), ("TS", 0.12), ("QC", 0.10)],
    "light_novel": [("TL", 0.42), ("TLC", 0.18), ("ED", 0.16), ("PR", 0.12), ("QC", 0.12)],
    "games": [("TL", 0.38), ("TLC", 0.14), ("ED", 0.12), ("PRG", 0.22), ("QC", 0.14)],
    "visual_novel": [("TL", 0.38), ("TLC", 0.14), ("ED", 0.12), ("PRG", 0.22), ("QC", 0.14)],
}


@dataclass
class EmpiricalPriors:
    """Parameters fitted from real release rows, or sensible fansub defaults."""

    log_mu: float = 3.0
    log_sigma: float = 0.75
    ar1_rho: float = 0.45
    delay_prob: float = 0.14
    delay_log_boost: float = 0.85
    collab_log_boost: float = 0.28
    workload_slope: float = 0.12
    weekend_log_boost: float = -0.18
    batch_drop_prob: float = 0.03
    kind_offsets: dict[str, float] = field(default_factory=dict)
    server_offsets: dict[str, float] = field(default_factory=dict)


def fit_priors(df: pd.DataFrame) -> EmpiricalPriors:
    """Estimate generative parameters from a real feature DataFrame."""
    clean = df.loc[(~df["is_batch_drop"].astype(bool)) & (df["lag_hours"] > 0) & (df["lag_hours"] <= 24 * 30)].copy()
    if len(clean) < 10:
        return EmpiricalPriors()

    y = np.log1p(clean["lag_hours"].to_numpy(dtype=float))
    log_mu = float(np.median(y))
    mad = float(np.median(np.abs(y - log_mu)))
    log_sigma = float(np.clip(1.4826 * mad, 0.35, 1.5))

    kind_offsets: dict[str, float] = {}
    for kind, grp in clean.groupby("project_kind"):
        vals = np.log1p(grp["lag_hours"].to_numpy(dtype=float))
        weight = len(vals) / (len(vals) + 10.0)
        kind_offsets[str(kind)] = float(weight * (np.median(vals) - log_mu))

    server_offsets: dict[str, float] = {}
    for srv, grp in clean.groupby("server_id"):
        vals = np.log1p(grp["lag_hours"].to_numpy(dtype=float))
        weight = len(vals) / (len(vals) + 8.0)
        server_offsets[str(srv)] = float(weight * (np.median(vals) - log_mu))

    delay_col = clean["has_delay_reason"].astype(bool)
    delay_prob = float(np.clip(delay_col.mean(), 0.03, 0.45))
    if delay_col.sum() >= 3 and (~delay_col).sum() >= 3:
        delay_log_boost = float(np.clip(np.median(y[delay_col]) - np.median(y[~delay_col]), 0.1, 2.0))
    else:
        delay_log_boost = 0.85

    valid_prev = clean.dropna(subset=["prev_lag_1"])
    if len(valid_prev) >= 15:
        corr = np.corrcoef(
            np.log1p(valid_prev["prev_lag_1"].to_numpy(dtype=float)),
            np.log1p(valid_prev["lag_hours"].to_numpy(dtype=float)),
        )[0, 1]
        ar1_rho = float(np.clip(corr if np.isfinite(corr) else 0.45, 0.0, 0.85))
    else:
        ar1_rho = 0.45

    batch_drop_prob = float(np.clip(df["is_batch_drop"].astype(bool).mean(), 0.0, 0.2))

    return EmpiricalPriors(
        log_mu=log_mu,
        log_sigma=log_sigma,
        ar1_rho=ar1_rho,
        delay_prob=delay_prob,
        delay_log_boost=delay_log_boost,
        batch_drop_prob=batch_drop_prob,
        kind_offsets=kind_offsets,
        server_offsets=server_offsets,
    )


def apply_scenario(priors: EmpiricalPriors, scenario: Scenario) -> tuple[EmpiricalPriors, float, bool]:
    """Return scenario-adjusted priors plus `(workload_multiplier, force_weekend)`."""
    p = EmpiricalPriors(**{**priors.__dict__, "kind_offsets": dict(priors.kind_offsets), "server_offsets": dict(priors.server_offsets)})
    if scenario == "workload_surge":
        return p, 2.5, False
    if scenario == "qc_bottleneck":
        p.log_mu += 0.55
        p.log_sigma += 0.15
        return p, 1.0, False
    if scenario == "weekend_shift":
        return p, 1.0, True
    if scenario == "heavy_tail_delays":
        p.delay_prob = min(p.delay_prob * 2.2, 0.55)
        p.delay_log_boost += 0.45
        p.log_sigma += 0.2
        return p, 1.0, False
    return p, 1.0, False


def generate_synthetic(
    priors: EmpiricalPriors | None = None,
    *,
    n_servers: int = 8,
    projects_per_server: int = 6,
    items_per_project: int = 12,
    scenario: Scenario = "baseline",
    seed: int = 42,
    start_date: str = "2026-01-01T00:00:00Z",
) -> tuple[pd.DataFrame, pd.DataFrame]:
    """Generate `(releases_df, roles_df)` matching `extract.py`'s exact schema."""
    rng = np.random.default_rng(seed)
    base_priors = priors or EmpiricalPriors()
    p, workload_mult, force_weekend = apply_scenario(base_priors, scenario)

    kinds = list(KIND_DEFAULTS.keys())
    kind_probs = [0.55, 0.08, 0.07, 0.15, 0.06, 0.05, 0.04]
    base_time = pd.Timestamp(start_date)

    release_rows: list[dict[str, object]] = []
    role_rows: list[dict[str, object]] = []
    event_counter = 0

    for s_idx in range(n_servers):
        server_id = f"srv_{s_idx:03d}"
        server_effect = p.server_offsets.get(server_id, float(rng.normal(0.0, 0.45)))

        for p_idx in range(projects_per_server):
            project_id = f"prj_{s_idx:03d}_{p_idx:02d}"
            kind = str(rng.choice(kinds, p=kind_probs))
            default_mu, default_sigma = KIND_DEFAULTS[kind]
            kind_effect = p.kind_offsets.get(kind, default_mu - base_priors.log_mu)
            project_effect = float(rng.normal(0.0, 0.35))
            is_collab = int(rng.random() < 0.18)

            profile = ROLE_PROFILES[kind]
            roles_total = len(profile)
            assignees = {role_key: f"usr_{s_idx:03d}_{int(rng.integers(0, 6)):02d}" for role_key, _ in profile}
            role_speeds = {role_key: float(rng.lognormal(0.0, 0.25)) for role_key, _ in profile}
            if scenario == "qc_bottleneck" and "QC" in role_speeds:
                role_speeds["QC"] *= 2.5

            n_items = 1 if kind == "movies" else int(rng.integers(max(4, items_per_project // 2), items_per_project + 1))
            offset_days = int(rng.integers(0, 120))
            air_dow = int(rng.choice([4, 5, 6]) if force_weekend else rng.integers(0, 7))
            air_hour = int(rng.choice([19, 20, 21, 22]) if force_weekend else rng.integers(0, 24))

            prev_lags: list[float] = []
            prev_eps = 0.0

            for num in range(1, n_items + 1):
                event_counter += 1
                sched = base_time + pd.Timedelta(days=offset_days + (num - 1) * 7)
                sched = sched + pd.Timedelta(days=(air_dow - sched.dayofweek) % 7)
                sched = sched.normalize() + pd.Timedelta(hours=air_hour)

                workload = max(1, int(round(rng.integers(1, 9) * workload_mult)))
                has_delay = int(rng.random() < p.delay_prob)
                roles_done = int(rng.integers(0, roles_total))
                is_weekend = int(sched.dayofweek >= 5)
                is_batch = int(num > 1 and rng.random() < p.batch_drop_prob)

                mu = (
                    p.log_mu
                    + server_effect
                    + kind_effect
                    + project_effect
                    + p.collab_log_boost * is_collab
                    + p.workload_slope * np.log1p(workload)
                    + p.weekend_log_boost * is_weekend
                    + p.delay_log_boost * has_delay
                    - 0.30 * (roles_done / roles_total)
                )
                if num in (1, n_items) and n_items > 1:
                    mu += 0.15

                shock = float(rng.normal(0.0, 0.5 * (p.log_sigma + default_sigma)))
                eps = p.ar1_rho * prev_eps + np.sqrt(1.0 - p.ar1_rho**2) * shock
                prev_eps = eps

                lag_hours = float(np.expm1(np.clip(mu + eps, 0.1, np.log1p(24 * 28))))
                if is_batch:
                    lag_hours = float(lag_hours * rng.uniform(1.8, 4.0))
                if rng.random() < 0.015:
                    lag_hours *= float(rng.uniform(2.0, 3.5))

                # Split lag across roles using noisy role shares so step durations sum to total lag
                raw_shares = np.array(
                    [share * role_speeds[rk] * float(rng.lognormal(0.0, 0.3)) for rk, share in profile],
                    dtype=float,
                )
                shares = raw_shares / raw_shares.sum()
                elapsed = 0.0
                if not is_batch:
                    for (role_key, _), share in zip(profile, shares, strict=True):
                        dur = max(0.05, lag_hours * float(share))
                        elapsed += dur
                        role_rows.append(
                            {
                                "project_id": project_id,
                                "server_id": server_id,
                                "project_kind": kind,
                                "number": num,
                                "role": role_key,
                                "user_id": assignees[role_key],
                                "duration_hours": round(dur, 3),
                                "since_schedule_hours": round(elapsed, 3),
                            }
                        )

                released_at = sched + pd.Timedelta(hours=lag_hours)
                time_since_last = float(rng.uniform(0.5, max(1.0, lag_hours * 0.5))) if roles_done > 0 else np.nan

                release_rows.append(
                    {
                        "event_id": f"syn_{event_counter:06d}",
                        "project_id": project_id,
                        "server_id": server_id,
                        "project_kind": kind,
                        "number": num,
                        "scheduled_at": sched.isoformat(),
                        "released_at": released_at.isoformat(),
                        "lag_hours": round(lag_hours, 3),
                        "batch_size": 4 if is_batch else 1,
                        "is_batch_drop": bool(is_batch),
                        "is_collab": is_collab,
                        "scheduled_dow": int(sched.dayofweek),
                        "scheduled_hour": int(sched.hour),
                        "roles_total": roles_total,
                        "roles_done": roles_done,
                        "progress_ratio": roles_done / roles_total,
                        "time_since_last_role_h": round(time_since_last, 2) if np.isfinite(time_since_last) else np.nan,
                        "has_delay_reason": has_delay,
                        "server_workload": workload,
                        "prev_lag_1": round(prev_lags[-1], 3) if prev_lags else np.nan,
                        "prev_med_3": round(float(np.median(prev_lags[-3:])), 3) if prev_lags else np.nan,
                        "is_synthetic": 1,
                    }
                )

                if not is_batch:
                    prev_lags.append(lag_hours)

    return pd.DataFrame(release_rows), pd.DataFrame(role_rows)


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate synthetic fansub release + role histories")
    parser.add_argument("--from-real", type=Path, help="Optional releases CSV from extract.py to fit priors from")
    parser.add_argument("--servers", type=int, default=8)
    parser.add_argument("--projects-per-server", type=int, default=6)
    parser.add_argument("--items-per-project", type=int, default=12)
    parser.add_argument(
        "--scenario",
        choices=("baseline", "workload_surge", "qc_bottleneck", "weekend_shift", "heavy_tail_delays"),
        default="baseline",
    )
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--roles-out", type=Path)
    args = parser.parse_args()

    priors = fit_priors(pd.read_csv(args.from_real)) if args.from_real else EmpiricalPriors()
    releases_df, roles_df = generate_synthetic(
        priors,
        n_servers=args.servers,
        projects_per_server=args.projects_per_server,
        items_per_project=args.items_per_project,
        scenario=args.scenario,
        seed=args.seed,
    )
    args.out.parent.mkdir(parents=True, exist_ok=True)
    releases_df.to_csv(args.out, index=False)
    roles_path = args.roles_out or args.out.with_name(f"{args.out.stem}_roles.csv")
    roles_df.to_csv(roles_path, index=False)
    print(f"Generated {len(releases_df)} releases and {len(roles_df)} role rows ({args.scenario})")


if __name__ == "__main__":
    main()
