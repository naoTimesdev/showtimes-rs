//! Pure-Rust training, calibration, and evaluation for [`ReleaseModel`].

use std::collections::HashMap;

use crate::{
    LINEAR_SCALE, LogStats, MIN_SPREAD, N_FEATURES, ReleaseFeatures, ReleaseModel, SHRINK_KIND,
    SHRINK_PROJECT, SHRINK_SERVER, SHRINK_USER_ROLE, feature_array, shrink_val,
};

/// One non-batch release training sample.
#[derive(Debug, Clone)]
pub struct ReleaseRow {
    /// Project ID (ULID string).
    pub project_id: String,
    /// Server ID (ULID string).
    pub server_id: String,
    /// Media kind (`series`, `movies`, `manga`, ...).
    pub project_kind: String,
    /// Progress item number (1-indexed).
    pub number: u64,
    /// Scheduled Unix timestamp in seconds (used for time ordering and recency decay).
    pub scheduled_unix: i64,
    /// Observed lag in hours (`released_at - scheduled_at`).
    pub lag_hours: f64,
    /// Whether the release was part of a multi-item batch drop (`batch_size >= 4`).
    pub is_batch_drop: bool,
    /// Whether the project is in a collaboration sync.
    pub is_collab: bool,
    /// Scheduled weekday (`0` = Monday .. `6` = Sunday, UTC).
    pub scheduled_dow: u8,
    /// Scheduled hour (`0..=23`, UTC).
    pub scheduled_hour: u8,
    /// Scheduled month (`1..=12`, UTC).
    pub scheduled_month: u8,
    /// Scheduled day of month (`1..=31`, UTC).
    pub scheduled_day: u8,
    /// Total roles on the project.
    pub roles_total: usize,
    /// Roles completed at snapshot time.
    pub roles_done: usize,
    /// Hours since the most recent role completion at snapshot time.
    pub time_since_last_role_h: Option<f64>,
    /// Whether a delay reason was active at snapshot time.
    pub has_delay_reason: bool,
    /// Open item count on the server at snapshot time.
    pub server_workload: f64,
    /// Lag of the previous released item of this project.
    pub prev_lag_hours: Option<f64>,
    /// Rolling median lag of the previous 3 released items of this project.
    pub prev_med_3_hours: Option<f64>,
}

/// One completed role step duration sample.
#[derive(Debug, Clone)]
pub struct RoleRow {
    /// Project ID (ULID string).
    pub project_id: String,
    /// Server ID (ULID string).
    pub server_id: String,
    /// Media kind (`series`, `movies`, `manga`, ...).
    pub project_kind: String,
    /// Progress item number.
    pub number: u64,
    /// Role key (e.g. `TL`, `TLC`, `QC`).
    pub role: String,
    /// Optional assignee user ID (ULID string).
    pub user_id: Option<String>,
    /// Step duration in hours (`role_done_at - prev_role_or_scheduled_at`).
    pub duration_hours: f64,
}

/// Summary metrics produced by [`evaluate`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EvalMetrics {
    /// Number of test rows evaluated.
    pub count: usize,
    /// Mean absolute error (hours) of the hierarchical median baseline.
    pub baseline_mae: f64,
    /// Mean absolute error (hours) of the fitted model P50.
    pub model_mae: f64,
    /// Fraction of test rows landing inside `[p25, p80]` (target ~0.55).
    pub interval_coverage: f64,
}

/// Training hyperparameters.
#[derive(Debug, Clone, Copy)]
pub struct FitOptions {
    /// L2 regularization penalty for Ridge weights (intercept is unpenalized).
    pub l2: f64,
    /// Exponential recency decay half-life in days.
    pub half_life_days: f64,
}

impl Default for FitOptions {
    fn default() -> Self {
        Self {
            l2: 3.0,
            half_life_days: 60.0,
        }
    }
}

fn quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

fn log_stats(values: &[f64]) -> LogStats {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let p50 = quantile(&sorted, 0.50);
    let p80 = quantile(&sorted, 0.80);
    let mut devs: Vec<f64> = sorted.iter().map(|v| (v - p50).abs()).collect();
    devs.sort_by(f64::total_cmp);
    let mad = quantile(&devs, 0.50);
    let spread = (1.4826 * mad).max(MIN_SPREAD);
    LogStats {
        p50,
        p80,
        spread,
        count: sorted.len().min(u32::MAX as usize) as u32,
    }
}

fn row_features(row: &ReleaseRow) -> [f64; N_FEATURES] {
    let roles_total = row.roles_total.max(1) as f64;
    let remaining_ratio = 1.0 - (row.roles_done as f64 / roles_total);
    feature_array(&ReleaseFeatures {
        project_id: &row.project_id,
        server_id: &row.server_id,
        project_kind: &row.project_kind,
        prev_lag_hours: row.prev_lag_hours,
        prev_med_3_hours: row.prev_med_3_hours,
        remaining_ratio,
        time_since_last_role_h: row.time_since_last_role_h,
        has_delay_reason: row.has_delay_reason,
        server_workload: row.server_workload,
        is_collab: row.is_collab,
        number: row.number,
        scheduled_dow: row.scheduled_dow,
        scheduled_hour: row.scheduled_hour,
        scheduled_month: row.scheduled_month,
        scheduled_day: row.scheduled_day,
        elapsed_hours: 0.0,
        remaining_roles: &[],
    })
}

/// Solve `A x = b` for a small square matrix using Gaussian elimination with partial pivoting.
fn solve_linear(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
    let n = b.len();
    for col in 0..n {
        let mut pivot_row = col;
        let mut pivot_abs = a[col][col].abs();
        for (r, row) in a.iter().enumerate().skip(col + 1) {
            let val = row[col].abs();
            if val > pivot_abs {
                pivot_abs = val;
                pivot_row = r;
            }
        }
        if pivot_abs < 1e-12 {
            continue;
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            b.swap(col, pivot_row);
        }
        let pivot = a[col][col];
        for r in (col + 1)..n {
            let factor = a[r][col] / pivot;
            if factor == 0.0 {
                continue;
            }
            for c in col..n {
                a[r][c] -= factor * a[col][c];
            }
            b[r] -= factor * b[col];
        }
    }

    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let pivot = a[r][r];
        if pivot.abs() < 1e-12 {
            continue;
        }
        let mut sum = b[r];
        for c in (r + 1)..n {
            sum -= a[r][c] * x[c];
        }
        x[r] = sum / pivot;
    }
    x
}

fn solve_weighted_ridge(x: &[[f64; N_FEATURES]], y: &[f64], weights: &[f64], l2: f64) -> Vec<f64> {
    let mut xtx = vec![vec![0.0; N_FEATURES]; N_FEATURES];
    let mut xty = vec![0.0; N_FEATURES];
    for ((row, &yi), &wi) in x.iter().zip(y).zip(weights) {
        for i in 0..N_FEATURES {
            let wxi = wi * row[i];
            xty[i] += wxi * yi;
            for j in i..N_FEATURES {
                xtx[i][j] += wxi * row[j];
            }
        }
    }
    for i in 0..N_FEATURES {
        for j in 0..i {
            xtx[i][j] = xtx[j][i];
        }
        if i > 0 {
            // Do not penalize the intercept
            xtx[i][i] += l2;
        }
    }
    solve_linear(xtx, xty)
}

fn group_stats<K: Eq + std::hash::Hash>(
    rows: impl Iterator<Item = (K, f64)>,
) -> HashMap<K, LogStats> {
    let mut buckets: HashMap<K, Vec<f64>> = HashMap::new();
    for (k, v) in rows {
        buckets.entry(k).or_default().push(v);
    }
    buckets
        .into_iter()
        .map(|(k, vals)| (k, log_stats(&vals)))
        .collect()
}

/// Fit a [`ReleaseModel`] from clean release and role-duration rows.
pub fn fit_model(
    releases: &[ReleaseRow],
    roles: &[RoleRow],
    calib: &[ReleaseRow],
    opts: FitOptions,
) -> ReleaseModel {
    let clean: Vec<&ReleaseRow> = releases
        .iter()
        .filter(|r| !r.is_batch_drop && r.lag_hours > 0.0 && r.lag_hours <= 24.0 * 30.0)
        .collect();
    if clean.is_empty() {
        return ReleaseModel::empty();
    }

    let y_logs: Vec<f64> = clean.iter().map(|r| r.lag_hours.ln_1p()).collect();
    let global_lag = log_stats(&y_logs);
    let kind_lag = group_stats(
        clean
            .iter()
            .zip(&y_logs)
            .map(|(r, &y)| (r.project_kind.clone(), y)),
    );
    let server_kind_lag = group_stats(
        clean
            .iter()
            .zip(&y_logs)
            .map(|(r, &y)| ((r.server_id.clone(), r.project_kind.clone()), y)),
    );
    let project_lag = group_stats(
        clean
            .iter()
            .zip(&y_logs)
            .map(|(r, &y)| (r.project_id.clone(), y)),
    );

    let max_t = clean.iter().map(|r| r.scheduled_unix).max().unwrap_or(0);
    let half_life = opts.half_life_days.max(1.0);
    let mut x_mat = Vec::with_capacity(clean.len());
    let mut target = Vec::with_capacity(clean.len());
    let mut recency = Vec::with_capacity(clean.len());

    for (r, &y) in clean.iter().zip(&y_logs) {
        let base = kind_lag
            .get(&r.project_kind)
            .map_or(global_lag.p50, |stat| {
                shrink_val(global_lag.p50, stat.p50, stat.count, SHRINK_KIND)
            });
        target.push(y - base);
        x_mat.push(row_features(r));
        let age_days = ((max_t - r.scheduled_unix).max(0) as f64) / 86_400.0;
        recency.push((-age_days / half_life).exp());
    }

    let weights = solve_weighted_ridge(&x_mat, &target, &recency, opts.l2);

    // Role duration tables
    let r_clean: Vec<&RoleRow> = roles
        .iter()
        .filter(|r| r.duration_hours > 0.0 && r.duration_hours <= 24.0 * 21.0)
        .collect();
    let global_role = group_stats(
        r_clean
            .iter()
            .map(|r| (r.role.clone(), r.duration_hours.ln_1p())),
    );
    let kind_role = group_stats(r_clean.iter().map(|r| {
        (
            (r.project_kind.clone(), r.role.clone()),
            r.duration_hours.ln_1p(),
        )
    }));
    let server_kind_role = group_stats(r_clean.iter().map(|r| {
        (
            (r.server_id.clone(), r.project_kind.clone(), r.role.clone()),
            r.duration_hours.ln_1p(),
        )
    }));
    let project_role = group_stats(r_clean.iter().map(|r| {
        (
            (r.project_id.clone(), r.role.clone()),
            r.duration_hours.ln_1p(),
        )
    }));

    let mut user_buckets: HashMap<(String, String), Vec<f64>> = HashMap::new();
    for r in &r_clean {
        if let Some(uid) = &r.user_id {
            // Measure speed relative to this project's own media kind, not global_role
            let prior = kind_role
                .get(&(r.project_kind.clone(), r.role.clone()))
                .filter(|s| s.count >= 3)
                .or_else(|| global_role.get(&r.role));
            if let Some(p) = prior {
                user_buckets
                    .entry((uid.clone(), r.role.clone()))
                    .or_default()
                    .push(r.duration_hours.ln_1p() - p.p50);
            }
        }
    }
    let user_role_offset = user_buckets
        .into_iter()
        .map(|((uid, role), mut diffs)| {
            diffs.sort_by(f64::total_cmp);
            let n = diffs.len() as f64;
            let w = n / (n + SHRINK_USER_ROLE);
            let offset = (w * quantile(&diffs, 0.50)).clamp(-0.75, 0.75);
            ((uid, role), offset)
        })
        .collect();

    let mut model = ReleaseModel {
        weights,
        residual_q25: -0.67,
        residual_q50: 0.0,
        residual_q80: 0.84,
        global_lag,
        kind_lag,
        server_kind_lag,
        project_lag,
        global_role,
        kind_role,
        server_kind_role,
        project_role,
        user_role_offset,
    };

    // Calibrate standardized conformal residual quantiles on held-out slice when available
    let cal_rows: Vec<&ReleaseRow> = if calib.len() >= 20 {
        calib
            .iter()
            .filter(|r| !r.is_batch_drop && r.lag_hours > 0.0 && r.lag_hours <= 24.0 * 30.0)
            .collect()
    } else {
        clean
    };
    let mut z_scores: Vec<f64> = cal_rows
        .iter()
        .map(|r| {
            let (base, spread, _) =
                model.base_log_lag(&r.project_id, &r.server_id, &r.project_kind);
            let feats = row_features(r);
            let lin: f64 = model.weights.iter().zip(feats).map(|(w, x)| w * x).sum();
            let center = base + LINEAR_SCALE * lin;
            (r.lag_hours.ln_1p() - center) / spread
        })
        .collect();
    z_scores.sort_by(f64::total_cmp);
    if !z_scores.is_empty() {
        model.residual_q25 = quantile(&z_scores, 0.25);
        model.residual_q50 = quantile(&z_scores, 0.50);
        model.residual_q80 = quantile(&z_scores, 0.80);
    }

    model
}

/// Evaluate a fitted model against the hierarchical median baseline on a held-out test slice.
pub fn evaluate(model: &ReleaseModel, train: &[ReleaseRow], test: &[ReleaseRow]) -> EvalMetrics {
    if test.is_empty() {
        return EvalMetrics {
            count: 0,
            baseline_mae: 0.0,
            model_mae: 0.0,
            interval_coverage: 0.0,
        };
    }
    let clean_train: Vec<&ReleaseRow> = train
        .iter()
        .filter(|r| !r.is_batch_drop && r.lag_hours > 0.0 && r.lag_hours <= 24.0 * 30.0)
        .collect();
    let median_of = |mut vals: Vec<f64>| {
        vals.sort_by(f64::total_cmp);
        quantile(&vals, 0.50)
    };
    let global_med = median_of(clean_train.iter().map(|r| r.lag_hours).collect());
    let mut by_kind: HashMap<&str, Vec<f64>> = HashMap::new();
    let mut by_srv: HashMap<&str, Vec<f64>> = HashMap::new();
    let mut by_prj: HashMap<&str, Vec<f64>> = HashMap::new();
    for r in &clean_train {
        by_kind
            .entry(&r.project_kind)
            .or_default()
            .push(r.lag_hours);
        by_srv.entry(&r.server_id).or_default().push(r.lag_hours);
        by_prj.entry(&r.project_id).or_default().push(r.lag_hours);
    }
    let kind_med: HashMap<&str, (f64, u32)> = by_kind
        .into_iter()
        .map(|(k, v)| (k, (median_of(v.clone()), v.len() as u32)))
        .collect();
    let srv_med: HashMap<&str, (f64, u32)> = by_srv
        .into_iter()
        .map(|(k, v)| (k, (median_of(v.clone()), v.len() as u32)))
        .collect();
    let prj_med: HashMap<&str, (f64, u32)> = by_prj
        .into_iter()
        .map(|(k, v)| (k, (median_of(v.clone()), v.len() as u32)))
        .collect();

    let mut base_err = 0.0;
    let mut model_err = 0.0;
    let mut covered = 0usize;
    for r in test {
        let mut est = global_med;
        if let Some(&(m, c)) = kind_med.get(r.project_kind.as_str()) {
            est = shrink_val(est, m, c, SHRINK_KIND);
        }
        if let Some(&(m, c)) = srv_med.get(r.server_id.as_str()) {
            est = shrink_val(est, m, c, SHRINK_SERVER);
        }
        if let Some(&(m, c)) = prj_med.get(r.project_id.as_str()) {
            est = shrink_val(est, m, c, SHRINK_PROJECT);
        }
        base_err += (r.lag_hours - est).abs();

        let roles_total = r.roles_total.max(1) as f64;
        let pred = model.predict_release_lag(&ReleaseFeatures {
            project_id: &r.project_id,
            server_id: &r.server_id,
            project_kind: &r.project_kind,
            prev_lag_hours: r.prev_lag_hours,
            prev_med_3_hours: r.prev_med_3_hours,
            remaining_ratio: 1.0 - (r.roles_done as f64 / roles_total),
            time_since_last_role_h: r.time_since_last_role_h,
            has_delay_reason: r.has_delay_reason,
            server_workload: r.server_workload,
            is_collab: r.is_collab,
            number: r.number,
            scheduled_dow: r.scheduled_dow,
            scheduled_hour: r.scheduled_hour,
            scheduled_month: r.scheduled_month,
            scheduled_day: r.scheduled_day,
            elapsed_hours: 0.0,
            remaining_roles: &[],
        });
        model_err += (r.lag_hours - pred.p50_hours).abs();
        if r.lag_hours >= pred.p25_hours && r.lag_hours <= pred.p80_hours {
            covered += 1;
        }
    }
    let n = test.len() as f64;
    EvalMetrics {
        count: test.len(),
        baseline_mae: base_err / n,
        model_mae: model_err / n,
        interval_coverage: covered as f64 / n,
    }
}
