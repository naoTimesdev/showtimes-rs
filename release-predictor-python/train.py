"""Train, evaluate, benchmark, and export the Rust-portable release & role predictor."""

from __future__ import annotations

import argparse
import time
from pathlib import Path

import numpy as np
import pandas as pd
from model import PortableModel, fit_model, predict_release_lag, predict_role_duration
from synthetic import ROLE_PROFILES, fit_priors, generate_synthetic


def _prepare(df: pd.DataFrame) -> pd.DataFrame:
    clean = df.loc[(~df["is_batch_drop"].astype(bool)) & (df["lag_hours"] > 0) & (df["lag_hours"] <= 24 * 30)].copy()
    clean["scheduled_at"] = pd.to_datetime(clean["scheduled_at"], utc=True)
    return clean.sort_values("scheduled_at").reset_index(drop=True)


def _hierarchical_median(train: pd.DataFrame, valid: pd.DataFrame) -> np.ndarray:
    global_med = float(np.median(train["lag_hours"]))
    kind_med = train.groupby("project_kind")["lag_hours"].median().to_dict()
    kind_cnt = train.groupby("project_kind")["lag_hours"].count().to_dict()
    srv_med = train.groupby("server_id")["lag_hours"].median().to_dict()
    srv_cnt = train.groupby("server_id")["lag_hours"].count().to_dict()
    prj_med = train.groupby("project_id")["lag_hours"].median().to_dict()
    prj_cnt = train.groupby("project_id")["lag_hours"].count().to_dict()

    preds = []
    for row in valid.itertuples(index=False):
        k_w = kind_cnt.get(row.project_kind, 0) / (kind_cnt.get(row.project_kind, 0) + 10.0)
        est = k_w * kind_med.get(row.project_kind, global_med) + (1.0 - k_w) * global_med
        s_w = srv_cnt.get(row.server_id, 0) / (srv_cnt.get(row.server_id, 0) + 6.0)
        est = s_w * srv_med.get(row.server_id, est) + (1.0 - s_w) * est
        p_w = prj_cnt.get(row.project_id, 0) / (prj_cnt.get(row.project_id, 0) + 4.0)
        est = p_w * prj_med.get(row.project_id, est) + (1.0 - p_w) * est
        preds.append(est)
    return np.asarray(preds, dtype=float)


def _mae(y_true: np.ndarray, y_pred: np.ndarray) -> float:
    return float(np.mean(np.abs(y_true - y_pred)))


def _predict_batch(
    model: PortableModel, df: pd.DataFrame, **overrides: object
) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    p25, p50, p80 = [], [], []
    for rec in df.itertuples(index=False):
        prev_val = getattr(rec, "prev_lag_1", np.nan)
        prev_lag = float(prev_val) if pd.notna(prev_val) else None
        roles_total = max(int(rec.roles_total), 1)
        workload = float(overrides.get("server_workload", rec.server_workload))
        if "workload_mult" in overrides:
            workload = float(rec.server_workload) * float(overrides["workload_mult"])
        has_delay = bool(overrides.get("has_delay_reason", rec.has_delay_reason))
        rem_ratio = float(overrides.get("remaining_ratio", 1.0 - (int(rec.roles_done) / roles_total)))

        a, b, c = predict_release_lag(
            model,
            project_id=str(rec.project_id),
            server_id=str(rec.server_id),
            project_kind=str(rec.project_kind),
            prev_lag_hours=prev_lag,
            remaining_ratio=rem_ratio,
            has_delay_reason=has_delay,
            server_workload=workload,
            is_collab=bool(rec.is_collab),
            is_weekend=int(rec.scheduled_dow) >= 5,
        )
        p25.append(a)
        p50.append(b)
        p80.append(c)
    return np.asarray(p25), np.asarray(p50), np.asarray(p80)


def run_training(
    releases: pd.DataFrame,
    roles: pd.DataFrame | None = None,
    *,
    augment: pd.DataFrame | None = None,
    augment_roles: pd.DataFrame | None = None,
    extrapolate: bool = False,
    export_path: Path | None = None,
) -> PortableModel:
    clean = _prepare(releases)
    if len(clean) < 30:
        raise SystemExit(f"Need at least 30 non-batch release rows, got {len(clean)}")

    split_idx = int(len(clean) * 0.8)
    train_df = clean.iloc[:split_idx].copy()
    valid_df = clean.iloc[split_idx:].copy()

    train_roles = roles.copy() if roles is not None else pd.DataFrame()
    if not train_roles.empty:
        train_keys = set(zip(train_df["project_id"], train_df["number"], strict=True))
        keep_mask = [k in train_keys for k in zip(train_roles["project_id"], train_roles["number"], strict=True)]
        valid_roles = train_roles.loc[[not m for m in keep_mask]].copy()
        train_roles = train_roles.loc[keep_mask].copy()
    else:
        valid_roles = pd.DataFrame()

    # Keep synthetic augmentation strictly inside training (never in validation)
    if augment is not None and not augment.empty:
        train_df = pd.concat([train_df, _prepare(augment)], ignore_index=True)
    if augment_roles is not None and not augment_roles.empty:
        train_roles = pd.concat([train_roles, augment_roles], ignore_index=True)

    t_fit = time.perf_counter()
    model = fit_model(train_df, train_roles)
    fit_ms = (time.perf_counter() - t_fit) * 1000.0

    y_valid = valid_df["lag_hours"].to_numpy(dtype=float)
    base_p50 = _hierarchical_median(train_df, valid_df)

    t_pred = time.perf_counter()
    p25, p50, p80 = _predict_batch(model, valid_df)
    pred_us = (time.perf_counter() - t_pred) * 1_000_000.0 / len(valid_df)

    coverage = float(np.mean((y_valid >= p25) & (y_valid <= p80)))
    print(f"Train rows: {len(train_df)} | Valid rows: {len(valid_df)} (time-based 80/20 split)")
    print(f"Fit time: {fit_ms:.1f} ms | Inference: {pred_us:.1f} µs/prediction (single-threaded Python)")  # ruff: ignore[ambiguous-unicode-character-string]
    print(f"Baseline MAE (hours):       {_mae(y_valid, base_p50):.2f}")
    print(f"Portable Linear MAE (h):    {_mae(y_valid, p50):.2f}")
    print(f"P25-P80 interval coverage:  {coverage * 100:.1f}% (target ~55%)")

    print("\nLearned linear weights (log1p hours residual):")
    for name, weight in zip(model.feature_names, model.weights, strict=True):
        print(f"  {name:18s}: {weight:+.4f}")

    # Per-role duration accuracy & sample table
    if not valid_roles.empty:
        role_preds = [
            predict_role_duration(
                model,
                str(r.role),
                project_id=str(r.project_id),
                server_id=str(r.server_id),
                project_kind=str(r.project_kind),
                user_id=str(r.user_id) if pd.notna(r.user_id) else None,
            )[0]
            for r in valid_roles.itertuples(index=False)
        ]
        role_true = valid_roles["duration_hours"].to_numpy(dtype=float)
        print(
            f"\nPer-role duration MAE ({len(valid_roles)} held-out steps): {_mae(role_true, np.asarray(role_preds)):.2f} h"
        )

        print("Typical global role durations (series profile):")
        for role_key, _ in ROLE_PROFILES["series"]:
            r50, r80, src = predict_role_duration(model, role_key, project_kind="series")
            print(f"  {role_key:4s} -> P50: {r50:5.1f}h | P80: {r80:5.1f}h  (source: {src})")

        # Live ETA example: overdue item with only QC left
        p_low, p_mid, p_high = predict_release_lag(
            model,
            project_id="prj_000_00",
            server_id="srv_000",
            project_kind="series",
            elapsed_hours=24.0,
            remaining_ratio=1.0 / 7.0,
            remaining_roles=[("QC", None)],
        )
        print(f"\nLive ETA demo (24h elapsed, only QC left): {p_low:.1f}h – {p_high:.1f}h (P50: {p_mid:.1f}h from scheduled_at)")  # ruff: ignore[ambiguous-unicode-character-string]

    if extrapolate:
        print("\nCounterfactual extrapolation (smooth linear log-lag):")
        sample = valid_df.iloc[-min(25, len(valid_df)) :]
        for label, overrides in (
            ("as_observed", {}),
            ("workload_2.5x", {"workload_mult": 2.5}),
            ("workload_10x", {"workload_mult": 10.0}),
            ("delay_reason_on", {"has_delay_reason": True}),
            ("only_1_role_left", {"remaining_ratio": 1.0 / 7.0}),
        ):
            _, q50, q80 = _predict_batch(model, sample, **overrides)
            print(f"  {label:18s} -> median P50: {np.median(q50):6.1f}h | median P80: {np.median(q80):6.1f}h")

        priors = fit_priors(train_df)
        print("\nOut-of-distribution synthetic stress-test (MAE vs shifted true lag):")
        for scen in ("workload_surge", "qc_bottleneck", "weekend_shift", "heavy_tail_delays"):
            ood, _ = generate_synthetic(priors, n_servers=4, projects_per_server=4, items_per_project=8, scenario=scen, seed=99)
            ood = _prepare(ood)
            _, ood_p50, _ = _predict_batch(model, ood)
            print(f"  {scen:18s} -> true med: {ood['lag_hours'].median():6.1f}h | pred med: {np.median(ood_p50):6.1f}h | MAE: {_mae(ood['lag_hours'].to_numpy(dtype=float), ood_p50):6.1f}h")

    if export_path is not None:
        model.save(export_path)
        size_kb = export_path.stat().st_size / 1024.0
        kind = "packed STMP" if export_path.suffix.lower() in (".stmp", ".bin") else "JSON"
        print(f"\nExported {kind} model to {export_path} ({size_kb:.1f} KB)")

    return model


def main() -> None:
    parser = argparse.ArgumentParser(description="Train portable release-time and role-duration predictor")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--synthetic", action="store_true", help="Run on generated synthetic data")
    group.add_argument("--data", type=Path, help="Real releases CSV produced by extract.py")
    parser.add_argument("--roles", type=Path, help="Real role-duration CSV produced by extract.py")
    parser.add_argument("--augment", type=Path, help="Optional synthetic releases CSV added to train split only")
    parser.add_argument("--augment-roles", type=Path, help="Optional synthetic roles CSV added to train split only")
    parser.add_argument("--extrapolate", action="store_true", help="Print counterfactual and OOD stress tests")
    parser.add_argument("--export", type=Path, help="Write model artifact (.stmp/.bin for packed binary, .json for debug)")
    args = parser.parse_args()

    if args.synthetic:
        releases, roles = generate_synthetic()
    else:
        releases = pd.read_csv(args.data)
        roles = pd.read_csv(args.roles) if args.roles else None

    aug = pd.read_csv(args.augment) if args.augment else None
    aug_roles = pd.read_csv(args.augment_roles) if args.augment_roles else None
    run_training(releases, roles, augment=aug, augment_roles=aug_roles, extrapolate=args.extrapolate, export_path=args.export)


if __name__ == "__main__":
    main()
