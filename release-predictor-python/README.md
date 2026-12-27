# Release-Time & Role-Duration Predictor

Fast, CPU-only, **pure-math** predictor designed to port cleanly to Rust with zero ML crates.

Predicts two things from `showtimes-rs` PostgreSQL `events`:
1. **Release time** (`P25 / P50 / P80` hours from `scheduled_at`, updating live as roles tick off and clamping past `elapsed + remaining roles`).
2. **Per-role duration** (`P50 / P80` hours each role usually takes, shrunk hierarchically: `project|role` → `server|role` → `kind|role` → `global|role`, plus optional per-assignee offset `user|role`).

Nothing in the Rust server depends on this directory yet.

## Why this model (instead of a GBDT)?

| Property | Hierarchical Shrinkage + Ridge Log-Lag | GBDT (LightGBM / HistGBT) |
|---|---|---|
| CPU inference | ~µs/prediction (8 multiplies + `exp`) | ~ms + tree traversal |
| Extrapolation (`workload_10x`) | Smooth linear extrapolation in log space | Clamps to max value seen in training |
| Per-role ETA & live overdue floor | Built-in | Needs separate pipeline |
| Interval calibration | Exact residual quantiles (`q25/q50/q80`) | Uncalibrated at small `n` |
| Rust port | ~80 lines of stdlib Rust loading `model.json` | Needs ONNX / external runtime |

## Files

| File | Purpose |
|---|---|
| `model.py` | Pure-math model (`fit_model`, `predict_release_lag`, `predict_role_duration`) + JSON export/load |
| `extract.py` | Read-only PostgreSQL extractor writing `releases.csv` and `roles.csv` |
| `synthetic.py` | Fits empirical priors from real data (or defaults) and generates synthetic release + role histories and OOD stress scenarios |
| `train.py` | Time-based 80/20 evaluation vs baseline, CPU benchmark, counterfactuals, and `--export model.json` |

## Exact `events` schema mapping

`ProjectChangedEvent` flattens `ProjectChange` directly into `events.data`:

| `change_type` | `events.data` fields | Use |
|---|---|---|
| `progress_release_changed` | `number`, `released`, `scheduled_at` | Target `lag_hours = timestamp - scheduled_at`; batch drops via `batch_id` count (`>= 4`) |
| `progress_role_changed` | `number`, `role`, `finished`, `user` | Per-role step duration (`role_done_at - prev_role_or_scheduled_at`) & live progress |
| `progress_delay_changed` | `number`, `old_reason`, `new_reason` | Snapshot `has_delay_reason` active prior to prediction |

## Quickstart

Run on synthetic data immediately (no DB or scikit-learn required):

```bash
cd release-predictor-python
uv run python train.py --synthetic --extrapolate --export /tmp/model.json
```

Extract real data (read-only) and train:

```bash
DATABASE_URL="postgres://..." uv run --extra db python extract.py --out data/real.csv
uv run python train.py --data data/real.csv --roles data/real_roles.csv --extrapolate --export data/model.json
```

## Packed binary format (`STMP`, `.stmp` / `.bin`)

Use `--export model.stmp` instead of `.json` for production. It uses **only** little-endian fixed-size records,
interned string dictionaries, and `u16`/`i16` milli-log fixed-point numbers (`round(log1p(h) * 1000)`, max error
`< 0.0005` in log space / ~0.05% on hours — zero `f16` crate or `serde` needed in Rust):

```text
HEADER (32 bytes, <4sHHHHHHIIII):
  magic="STMP" (4B), version=3 (u16), flags=0 (u16),
  n_weights (u16), n_kinds (u16), n_roles (u16), reserved (u16),
  n_servers (u32), n_projects (u32), n_users (u32), global_count (u32)

SCALARS (f32 LE):
  global_p50, global_p80, global_spread, residual_q25, residual_q50, residual_q80, weights[n_weights]

STRING DICTIONARIES (u8 len + utf8 bytes, interned once):
  kinds[n_kinds], roles[n_roles], servers[n_servers], projects[n_projects], users[n_users]

DENSE TABLES (8B/entry: u16 p50_milli, u16 p80_milli, u16 spread_milli, u16 count):
  kind_lag[n_kinds], project_lag[n_projects], global_role[n_roles]

SPARSE TABLES (u32 count + packed rows):
  server_kind_lag:  [u32 server_id, u16 kind_id, LogStat(8B)]              (14B/row)
  kind_role:        [u16 kind_id, u16 role_id, LogStat(8B)]                (12B/row)
  server_kind_role: [u32 server_id, u16 kind_id, u16 role_id, LogStat(8B)] (16B/row)
  project_role:     [u32 project_id, u16 role_id, LogStat(8B)]             (14B/row)
  user_role_offset: [u32 user_id, u16 role_id, i16 off_milli]              (8B/row)
```

`.json` is still supported for human inspection during debugging.

## Direct Rust port formula

Load `model.json` once into memory. For a release prediction:

```rust
let mut base = shrink(global.p50, kind_lag.get(kind), 10.0);
base = shrink(base, server_lag.get(server_id), 6.0);
base = shrink(base, project_lag.get(project_id), 4.0);

let features = [
    1.0,
    f64::from(prev_lag.is_some()),
    prev_lag.map_or(0.0, f64::ln_1p),
    remaining_ratio.clamp(0.0, 1.0),
    f64::from(has_delay_reason),
    server_workload.max(0.0).ln_1p(),
    f64::from(is_collab),
    f64::from(is_weekend),
];
let lin: f64 = weights.iter().zip(features).map(|(w, x)| w * x).sum();
let center = base + 0.65 * lin;
let p25 = (center + residual_q25).max(0.0).exp_m1();
let p50 = (center + residual_q50).max(0.0).exp_m1();
let p80 = (center + residual_q80).max(0.0).exp_m1();
```

And if `elapsed_hours > 0`, floor `p50` at `elapsed_hours + sum(remaining_roles.p50)` and `p80` at `elapsed_hours + sum(remaining_roles.p80)`.
