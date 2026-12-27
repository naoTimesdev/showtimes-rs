"""Train and evaluate hierarchical median baseline vs quantile GBDT release-time predictor."""

from __future__ import annotations

import argparse
from pathlib import Path
from typing import Any

import numpy as np
import pandas as pd
from sklearn.compose import ColumnTransformer
from sklearn.ensemble import HistGradientBoostingRegressor
from sklearn.metrics import mean_absolute_error, mean_pinball_loss
from sklearn.pipeline import Pipeline
from sklearn.preprocessing import OneHotEncoder

from synthetic import fit_priors, generate_synthetic

QUANTILES = (0.25, 0.50, 0.80)
NUMERIC_FEATURES = [
    "number",
    "is_collab",
    "scheduled_dow",
    "scheduled_hour",
    "roles_total",
    "roles_done",
    "progress_ratio",
    "time_since_last_role_h",
    "has_delay_reason",
    "server_workload",
    "prev_lag_1",
    "prev_med_3",
]
CATEGORICAL_FEATURES = ["project_kind", "server_id"]


def _make_regressor(alpha: float) -> Any:
    """Use LightGBM when installed, otherwise scikit-learn HistGradientBoostingRegressor."""
    try:
        import lightgbm as lgb

        return lgb.LGBMRegressor(
            objective="quantile",
            alpha=alpha,
            n_estimators=120,
            learning_rate=0.05,
            num_leaves=12,
            min_child_samples=20,
            reg_lambda=1.0,
            random_state=42,
            verbose=-1,
        )
    except ImportError:
        return HistGradientBoostingRegressor(
            loss="quantile",
            quantile=alpha,
            max_iter=120,
            learning_rate=0.05,
            max_leaf_nodes=12,
            min_samples_leaf=20,
            l2_regularization=1.0,
            random_state=42,
        )


def _hierarchical_median(train: pd.DataFrame, valid: pd.DataFrame) -> np.ndarray:
    """Shrink project median -> server median -> kind median -> global median."""
    global_med = float(np.median(train["lag_hours"]))
    kind_med = train.groupby("project_kind")["lag_hours"].median().to_dict()
    kind_cnt = train.groupby("project_kind")["lag_hours"].count().to_dict()
    srv_med = train.groupby("server_id")["lag_hours"].median().to_dict()
    srv_cnt = train.groupby("server_id")["lag_hours"].count().to_dict()
    prj_med = train.groupby("project_id")["lag_hours"].median().to_dict()
    prj_cnt = train.groupby("project_id")["lag_hours"].count().to_dict()

    preds = []
    for row in valid.itertuples(index=False):
        k_val = kind_med.get(row.project_kind, global_med)
        k_w = kind_cnt.get(row.project_kind, 0) / (kind_cnt.get(row.project_kind, 0) + 10.0)
        est = k_w * k_val + (1 - k_w) * global_med

        s_val = srv_med.get(row.server_id, est)
        s_w = srv_cnt.get(row.server_id, 0) / (srv_cnt.get(row.server_id, 0) + 6.0)
        est = s_w * s_val + (1 - s_w) * est

        p_val = prj_med.get(row.project_id, est)
        p_w = prj_cnt.get(row.project_id, 0) / (prj_cnt.get(row.project_id, 0) + 4.0)
        est = p_w * p_val + (1 - p_w) * est
        preds.append(est)

    return np.asarray(preds, dtype=float)


def _build_pipeline(alpha: float) -> Pipeline:
    pre = ColumnTransformer(
        [
            ("num", "passthrough", NUMERIC_FEATURES),
            ("cat", OneHotEncoder(handle_unknown="ignore", sparse_output=False), CATEGORICAL_FEATURES),
        ]
    )
    return Pipeline([("pre", pre), ("model", _make_regressor(alpha))])


def _prepare(df: pd.DataFrame) -> pd.DataFrame:
    clean = df.loc[(~df["is_batch_drop"].astype(bool)) & (df["lag_hours"] > 0) & (df["lag_hours"] <= 24 * 30)].copy()
    clean["scheduled_at"] = pd.to_datetime(clean["scheduled_at"], utc=True)
    return clean.sort_values("scheduled_at").reset_index(drop=True)


def run_training(df: pd.DataFrame, *, augment: pd.DataFrame | None = None, extrapolate: bool = False) -> None:
    clean = _prepare(df)
    if len(clean) < 30:
        raise SystemExit(f"Need at least 30 non-batch release rows, got {len(clean)}")

    split_idx = int(len(clean) * 0.8)
    train_df = clean.iloc[:split_idx].copy()
    valid_df = clean.iloc[split_idx:].copy()

    # Keep synthetic augmentation strictly inside training (never in validation!)
    if augment is not None and not augment.empty:
        aug_clean = _prepare(augment)
        train_df = pd.concat([train_df, aug_clean], ignore_index=True)

    y_train = np.log1p(train_df["lag_hours"].to_numpy(dtype=float))
    y_valid = valid_df["lag_hours"].to_numpy(dtype=float)

    base_p50 = _hierarchical_median(train_df, valid_df)
    models = {}
    preds = {}
    for alpha in QUANTILES:
        pipe = _build_pipeline(alpha)
        pipe.fit(train_df[NUMERIC_FEATURES + CATEGORICAL_FEATURES], y_train)
        models[alpha] = pipe
        preds[alpha] = np.expm1(np.clip(pipe.predict(valid_df[NUMERIC_FEATURES + CATEGORICAL_FEATURES]), 0.0, None))

    # Enforce monotonic quantiles (p25 <= p50 <= p80)
    p25 = np.minimum(preds[0.25], preds[0.50])
    p50 = preds[0.50]
    p80 = np.maximum(preds[0.80], preds[0.50])

    print(f"Train rows: {len(train_df)} | Valid rows: {len(valid_df)} (time-based 80/20 split)")
    print(f"Baseline MAE (hours): {mean_absolute_error(y_valid, base_p50):.2f}")
    print(f"GBDT P50 MAE (hours): {mean_absolute_error(y_valid, p50):.2f}")
    print(f"GBDT P50 pinball loss: {mean_pinball_loss(y_valid, p50, alpha=0.50):.2f}")
    coverage = float(np.mean((y_valid >= p25) & (y_valid <= p80)))
    print(f"P25-P80 interval coverage: {coverage * 100:.1f}% (target ~55%)")

    if extrapolate:
        print("\nCounterfactual extrapolation on latest validation batch:")
        base_sample = valid_df.iloc[-min(25, len(valid_df)) :][NUMERIC_FEATURES + CATEGORICAL_FEATURES].copy()
        scenarios = {
            "as_observed": base_sample,
            "workload_2.5x": base_sample.assign(server_workload=np.round(base_sample["server_workload"] * 2.5)),
            "delay_reason_on": base_sample.assign(has_delay_reason=1),
            "almost_done_roles": base_sample.assign(
                roles_done=np.maximum(base_sample["roles_total"] - 1, 0),
                progress_ratio=np.maximum(base_sample["roles_total"] - 1, 0) / base_sample["roles_total"],
            ),
        }
        for name, frame in scenarios.items():
            q50 = np.expm1(np.clip(models[0.50].predict(frame), 0.0, None))
            q80 = np.expm1(np.clip(models[0.80].predict(frame), 0.0, None))
            print(f"  {name:18s} -> median P50: {np.median(q50):6.1f}h | median P80: {np.median(q80):6.1f}h")

        # Weird regime stress-test: evaluate trained model on freshly generated out-of-distribution scenario
        priors = fit_priors(train_df)
        print("\nOut-of-distribution synthetic stress-test (MAE vs true shifted lag):")
        for scen in ("workload_surge", "qc_bottleneck", "weekend_shift", "heavy_tail_delays"):
            ood = _prepare(generate_synthetic(priors, n_servers=4, projects_per_server=4, items_per_project=8, scenario=scen, seed=99))
            ood_pred = np.expm1(np.clip(models[0.50].predict(ood[NUMERIC_FEATURES + CATEGORICAL_FEATURES]), 0.0, None))
            print(f"  {scen:18s} -> true med: {ood['lag_hours'].median():6.1f}h | pred med: {np.median(ood_pred):6.1f}h | MAE: {mean_absolute_error(ood['lag_hours'], ood_pred):6.1f}h")


def main() -> None:
    parser = argparse.ArgumentParser(description="Train release-time quantile predictor")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--synthetic", action="store_true", help="Run on generated synthetic data")
    group.add_argument("--data", type=Path, help="Real CSV produced by extract.py")
    parser.add_argument("--augment", type=Path, help="Optional synthetic CSV added to training split only")
    parser.add_argument("--extrapolate", action="store_true", help="Print counterfactual and OOD stress tests")
    args = parser.parse_args()

    df = generate_synthetic() if args.synthetic else pd.read_csv(args.data)
    augment = pd.read_csv(args.augment) if args.augment else None
    run_training(df, augment=augment, extrapolate=args.extrapolate)


if __name__ == "__main__":
    main()
