# Release-Time Predictor (Experimental Design)

Offline Python prototype for predicting how long a fansub/scanlation/game progress item takes to release after `scheduled_at`, using PostgreSQL `events` logged by `showtimes-rs`.

Nothing in the Rust server depends on this directory yet.

## Pipeline

```text
PostgreSQL (read-only)
  events + projects + project_roles + collab_sync_projects
            │
            ▼
       extract.py      ──► Leak-free snapshot rows (CSV/Parquet)
            │              + empirical parameters (JSON)
            ▼
      synthetic.py     ──► Fit real stats (log-normal lag, AR(1) momentum,
            │              workload effect, delay shocks, role shares)
            │              and synthesize histories + stress scenarios
            ▼
        train.py       ──► Time-split eval:
                           1. Hierarchical median baseline (project → server → kind → global)
                           2. Quantile GBDT (LightGBM if installed, else scikit-learn HistGBT)
                              predicting P25 / P50 / P80 of log1p(lag_hours)
                           3. Counterfactual extrapolation (--extrapolate)
```

## Exact `events` schema mapping

`ProjectChangedEvent` flattens `ProjectChange` straight into `events.data` (indexed on `change_type`, `project_id`, `server_id`, `batch_id`):

| `change_type` | Relevant `events.data` fields | Use |
|---|---|---|
| `progress_release_changed` | `number`, `released`, `scheduled_at` | Target `lag_hours = timestamp - scheduled_at`; detect batch drops via `batch_id` count |
| `progress_role_changed` | `number`, `role`, `finished`, `user` | Live stage progress (`roles_done`, `time_since_last_role_h`) and per-role transition times |
| `progress_delay_changed` | `number`, `old_reason`, `new_reason` | Snapshot `has_delay_reason` active at prediction time |

## Preventing leakage and bad data

- **Temporal split only**: train on older items, validate on newer items. Never randomly shuffle.
- **Snapshot features**: role states, delay flag, and open staff workload are computed strictly *as of* `snapshot_time <= released_at`.
- **Batch drops**: releases with `batch_size >= 4` sharing the same `batch_id` are flagged (`is_batch_drop`) and excluded from single-item lag training by default.
- **Log target**: fit `log1p(max(lag_hours, 0.0))` so predicted intervals are always positive and handle heavy-tailed delays.

## Synthetic data & weird extrapolation

`synthetic.py` supports two modes:

1. **Cold-start defaults**: realistic multi-server fansub priors when no real releases exist yet.
2. **Fit from real data** (`--from-real events.csv`): estimates global/kind/server log-normal lag parameters, AR(1) episode-to-episode momentum, weekend & workload multipliers, delay-reason shock probability/size, and per-role stage completion shares.

Built-in counterfactual/extrapolation modes let you stress-test scenarios that haven't happened yet:
- `baseline`: normal calibrated behavior
- `workload_surge`: 2.5× staff workload multiplier
- `qc_bottleneck`: final role/QC takes 2.5× longer
- `weekend_shift`: airing times shifted to Fri/Sat evenings
- `heavy_tail_delays`: more frequent and larger delay shocks

## Quickstart

Run on synthetic data immediately (no DB required):

```bash
cd release-predictor-python
uv run python train.py --synthetic --extrapolate
```

Extract real data from PostgreSQL (read-only) and generate an augmented dataset:

```bash
DATABASE_URL="postgres://..." uv run --extra db python extract.py --out data/real_events.csv
uv run python synthetic.py --from-real data/real_events.csv --scenario workload_surge --out data/synth.csv
uv run python train.py --data data/real_events.csv --augment data/synth.csv --extrapolate
```

Install `--extra lgbm` if you want LightGBM instead of scikit-learn's `HistGradientBoostingRegressor`.

## Production integration (later)

When you have a few hundred real releases:
1. Run `extract.py` + `train.py` nightly against a read-only DB role.
2. Compare pinball loss and interval coverage on the most recent 20% time slice against the hierarchical median baseline.
3. Only promote the GBDT when it consistently beats the baseline; write `{project_id, number, p25_at, p50_at, p80_at, model_version}` into a small cache table for GraphQL to read.
