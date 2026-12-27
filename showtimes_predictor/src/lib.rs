//! Pure-Rust loader and evaluator for packed `STMP` v3 release-time and role-duration models.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, RwLock},
};

pub mod fit;
pub use fit::{EvalMetrics, FitOptions, ReleaseRow, RoleRow, evaluate, fit_model};

const STMP_MAGIC: &[u8; 4] = b"STMP";
const STMP_VERSION: u16 = 3;
const HEADER_SIZE: usize = 32;
const STAT_SIZE: usize = 8;
const N_FEATURES: usize = 17;
const MILLI_SCALE: f64 = 1000.0;
const MIN_SPREAD: f64 = 0.15;
const LINEAR_SCALE: f64 = 0.65;

/// Minimum samples before trusting a bucket on its own and reporting it as the prediction `source`.
const MIN_BUCKET_SAMPLES: u32 = 3;

const SHRINK_KIND: f64 = 10.0;
const SHRINK_SERVER: f64 = 6.0;
const SHRINK_PROJECT: f64 = 4.0;
const SHRINK_ROLE_KIND: f64 = 8.0;
const SHRINK_ROLE_SERVER: f64 = 5.0;
const SHRINK_ROLE_PROJECT: f64 = 3.0;
const SHRINK_USER_ROLE: f64 = 5.0;

/// Errors returned when parsing a packed `.stmp` model buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    /// Header magic bytes do not match `STMP`.
    InvalidMagic,
    /// Unsupported format version.
    UnsupportedVersion(u16),
    /// Buffer ended before a field finished.
    Truncated(&'static str),
    /// Invalid UTF-8 in a string dictionary entry.
    InvalidUtf8,
    /// A packed row referenced a dictionary index out of bounds.
    InvalidIndex(&'static str),
    /// Extra unread bytes remained at the end of the file.
    TrailingBytes(usize),
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidMagic => write!(f, "invalid STMP magic bytes"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported STMP version {v}"),
            Self::Truncated(what) => write!(f, "truncated STMP data while reading {what}"),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in STMP string dictionary"),
            Self::InvalidIndex(what) => write!(f, "out-of-bounds STMP index in {what}"),
            Self::TrailingBytes(n) => write!(f, "{n} unexpected trailing bytes in STMP file"),
        }
    }
}

impl std::error::Error for ModelError {}

/// Compact summary of a `log1p(hours)` distribution.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogStats {
    /// Median in `log1p(hours)`.
    pub p50: f64,
    /// 80th percentile in `log1p(hours)`.
    pub p80: f64,
    /// Robust spread (`1.4826 * MAD`) in `log1p(hours)`.
    pub spread: f64,
    /// Sample count backing this bucket.
    pub count: u32,
}

/// Predicted release lag quantiles (in hours from `scheduled_at`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReleasePrediction {
    /// 25th percentile lag in hours.
    pub p25_hours: f64,
    /// Median (50th percentile) lag in hours.
    pub p50_hours: f64,
    /// 80th percentile lag in hours.
    pub p80_hours: f64,
    /// Shrinkage tier that supplied the base estimate (`project`, `server`, `kind`, or `global`).
    pub source: &'static str,
}

/// Estimated duration quantiles (in hours) for a single role.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoleEstimate {
    /// Median duration in hours.
    pub p50_hours: f64,
    /// 80th percentile duration in hours.
    pub p80_hours: f64,
    /// Shrinkage tier that supplied the estimate (`project`, `server`, `kind`, `global`, or `fallback`).
    pub source: &'static str,
}

/// Inputs for [`ReleaseModel::predict_release_lag`].
#[derive(Debug, Clone)]
pub struct ReleaseFeatures<'a> {
    /// Project ID (ULID string).
    pub project_id: &'a str,
    /// Server ID (ULID string).
    pub server_id: &'a str,
    /// Media kind name (`series`, `movies`, `manga`, ...).
    pub project_kind: &'a str,
    /// Lag in hours of the immediately preceding released item.
    pub prev_lag_hours: Option<f64>,
    /// Rolling median lag in hours of the last 3 released items.
    pub prev_med_3_hours: Option<f64>,
    /// Fraction of roles still unfinished (`0.0..=1.0`).
    pub remaining_ratio: f64,
    /// Hours since the most recent role completion on this item.
    pub time_since_last_role_h: Option<f64>,
    /// Whether a delay reason is currently set on this item.
    pub has_delay_reason: bool,
    /// Number of open/unreleased items on the server.
    pub server_workload: f64,
    /// Whether the project participates in a collaboration sync.
    pub is_collab: bool,
    /// Progress item number (1-indexed).
    pub number: u64,
    /// Scheduled weekday (`0` = Monday .. `6` = Sunday, UTC).
    pub scheduled_dow: u8,
    /// Scheduled hour (`0..=23`, UTC).
    pub scheduled_hour: u8,
    /// Scheduled month (`1..=12`, UTC).
    pub scheduled_month: u8,
    /// Scheduled day of month (`1..=31`, UTC).
    pub scheduled_day: u8,
    /// Hours elapsed since `scheduled_at` (0 when not yet due).
    pub elapsed_hours: f64,
    /// Remaining unfinished roles as `(role_key, optional_user_id)` pairs for the live floor.
    pub remaining_roles: &'a [(&'a str, Option<&'a str>)],
}

/// In-memory representation of a packed `STMP` v3 model artifact.
#[derive(Debug, Clone)]
pub struct ReleaseModel {
    weights: Vec<f64>,
    residual_q25: f64,
    residual_q50: f64,
    residual_q80: f64,
    global_lag: LogStats,
    kind_lag: HashMap<String, LogStats>,
    server_kind_lag: HashMap<(String, String), LogStats>,
    project_lag: HashMap<String, LogStats>,
    global_role: HashMap<String, LogStats>,
    kind_role: HashMap<(String, String), LogStats>,
    server_kind_role: HashMap<(String, String, String), LogStats>,
    project_role: HashMap<(String, String), LogStats>,
    user_role_offset: HashMap<(String, String), f64>,
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], ModelError> {
        let end = self.pos.checked_add(n).ok_or(ModelError::Truncated(what))?;
        let slice = self
            .buf
            .get(self.pos..end)
            .ok_or(ModelError::Truncated(what))?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self, what: &'static str) -> Result<u8, ModelError> {
        Ok(self.take(1, what)?[0])
    }

    fn read_u16(&mut self, what: &'static str) -> Result<u16, ModelError> {
        let b: [u8; 2] = self.take(2, what)?.try_into().unwrap();
        Ok(u16::from_le_bytes(b))
    }

    fn read_i16(&mut self, what: &'static str) -> Result<i16, ModelError> {
        let b: [u8; 2] = self.take(2, what)?.try_into().unwrap();
        Ok(i16::from_le_bytes(b))
    }

    fn read_u32(&mut self, what: &'static str) -> Result<u32, ModelError> {
        let b: [u8; 4] = self.take(4, what)?.try_into().unwrap();
        Ok(u32::from_le_bytes(b))
    }

    fn read_f32(&mut self, what: &'static str) -> Result<f64, ModelError> {
        let b: [u8; 4] = self.take(4, what)?.try_into().unwrap();
        Ok(f64::from(f32::from_le_bytes(b)))
    }

    fn read_stat(&mut self) -> Result<Option<LogStats>, ModelError> {
        let p50_m = self.read_u16("stat.p50")?;
        let p80_m = self.read_u16("stat.p80")?;
        let spread_m = self.read_u16("stat.spread")?;
        let count = self.read_u16("stat.count")?;
        if count == 0 {
            return Ok(None);
        }
        Ok(Some(LogStats {
            p50: f64::from(p50_m) / MILLI_SCALE,
            p80: f64::from(p80_m) / MILLI_SCALE,
            spread: f64::from(spread_m) / MILLI_SCALE,
            count: u32::from(count),
        }))
    }

    fn read_str_table(
        &mut self,
        count: usize,
        what: &'static str,
    ) -> Result<Vec<String>, ModelError> {
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let len = usize::from(self.read_u8(what)?);
            let bytes = self.take(len, what)?;
            let text = std::str::from_utf8(bytes)
                .map_err(|_| ModelError::InvalidUtf8)?
                .to_string();
            out.push(text);
        }
        Ok(out)
    }

    fn read_dense(&mut self, keys: &[String]) -> Result<HashMap<String, LogStats>, ModelError> {
        let mut map = HashMap::with_capacity(keys.len());
        for key in keys {
            if let Some(stat) = self.read_stat()? {
                map.insert(key.clone(), stat);
            }
        }
        Ok(map)
    }
}

fn to_u16_milli(value: f64) -> u16 {
    (value * MILLI_SCALE)
        .round()
        .clamp(0.0, f64::from(u16::MAX)) as u16
}

fn to_i16_milli(value: f64) -> i16 {
    (value * MILLI_SCALE)
        .round()
        .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

fn write_stat(out: &mut Vec<u8>, stat: Option<&LogStats>) {
    match stat {
        None => out.extend_from_slice(&[0u8; STAT_SIZE]),
        Some(s) => {
            out.extend_from_slice(&to_u16_milli(s.p50).to_le_bytes());
            out.extend_from_slice(&to_u16_milli(s.p80).to_le_bytes());
            out.extend_from_slice(&to_u16_milli(s.spread).to_le_bytes());
            out.extend_from_slice(&(s.count.min(u32::from(u16::MAX)) as u16).to_le_bytes());
        }
    }
}

fn write_str_table(
    out: &mut Vec<u8>,
    items: &[String],
) -> Result<HashMap<String, usize>, ModelError> {
    let mut index = HashMap::with_capacity(items.len());
    for (i, text) in items.iter().enumerate() {
        let bytes = text.as_bytes();
        if bytes.len() > usize::from(u8::MAX) {
            return Err(ModelError::InvalidIndex("string entry exceeds 255 bytes"));
        }
        out.push(bytes.len() as u8);
        out.extend_from_slice(bytes);
        index.insert(text.clone(), i);
    }
    Ok(index)
}

/// Whether a media kind is typically released as a single entry (no episode-to-episode history).
pub fn is_single_entry_kind(kind: &str) -> bool {
    matches!(kind, "movies" | "books" | "games" | "visual_novel")
}

fn feature_array(f: &ReleaseFeatures<'_>) -> [f64; N_FEATURES] {
    let has_prev = f.prev_lag_hours.is_some_and(|v| v.is_finite() && v >= 0.0);
    let prev_log = if has_prev {
        f.prev_lag_hours.unwrap().ln_1p()
    } else {
        0.0
    };
    let has_med3 = f
        .prev_med_3_hours
        .is_some_and(|v| v.is_finite() && v >= 0.0);
    let med3_log = if has_med3 {
        f.prev_med_3_hours.unwrap().ln_1p()
    } else {
        prev_log
    };
    let trend = if has_prev && has_med3 {
        (prev_log - med3_log).clamp(-2.0, 2.0)
    } else {
        0.0
    };

    let has_since = f
        .time_since_last_role_h
        .is_some_and(|v| v.is_finite() && v >= 0.0);
    let log_since = if has_since {
        f.time_since_last_role_h.unwrap().ln_1p()
    } else {
        0.0
    };

    let is_season_start =
        f64::from(matches!(f.scheduled_month, 1 | 4 | 7 | 10) && f.scheduled_day <= 21);
    let dow_angle = std::f64::consts::TAU * f64::from(f.scheduled_dow % 7) / 7.0;
    let hour_angle = std::f64::consts::TAU * f64::from(f.scheduled_hour % 24) / 24.0;

    [
        1.0,
        f64::from(has_prev),
        prev_log,
        med3_log,
        trend,
        f.remaining_ratio.clamp(0.0, 1.0),
        f64::from(has_since),
        log_since,
        f64::from(f.has_delay_reason),
        f.server_workload.max(0.0).ln_1p(),
        f64::from(f.is_collab),
        f64::from(f.number == 1 && !is_single_entry_kind(f.project_kind)),
        is_season_start,
        dow_angle.sin(),
        dow_angle.cos(),
        hour_angle.sin(),
        hour_angle.cos(),
    ]
}

fn shrink_val(prior: f64, value: f64, count: u32, strength: f64) -> f64 {
    let n = f64::from(count);
    let weight = n / (n + strength);
    weight * value + (1.0 - weight) * prior
}

fn median_pair(pairs: Vec<(f64, f64)>) -> Option<(f64, f64)> {
    if pairs.is_empty() {
        return None;
    }
    let mid = pairs.len() / 2;
    let pick = |mut vals: Vec<f64>| {
        vals.sort_by(f64::total_cmp);
        if vals.len().is_multiple_of(2) {
            0.5 * (vals[mid - 1] + vals[mid])
        } else {
            vals[mid]
        }
    };
    let p50 = pick(pairs.iter().map(|p| p.0).collect());
    let p80 = pick(pairs.into_iter().map(|p| p.1).collect());
    Some((p50, p80))
}

impl ReleaseModel {
    /// Return an empty default model with zeroed weights.
    pub fn empty() -> Self {
        Self {
            weights: vec![0.0; N_FEATURES],
            residual_q25: -0.67,
            residual_q50: 0.0,
            residual_q80: 0.84,
            global_lag: LogStats {
                p50: 3.0,
                p80: 3.7,
                spread: 0.75,
                count: 0,
            },
            kind_lag: HashMap::new(),
            server_kind_lag: HashMap::new(),
            project_lag: HashMap::new(),
            global_role: HashMap::new(),
            kind_role: HashMap::new(),
            server_kind_role: HashMap::new(),
            project_role: HashMap::new(),
            user_role_offset: HashMap::new(),
        }
    }

    /// Serialize this model into the packed little-endian `STMP` v3 binary format.
    pub fn to_stmp(&self) -> Result<Vec<u8>, ModelError> {
        let mut kind_set: BTreeSet<String> = self.kind_lag.keys().cloned().collect();
        kind_set.extend(self.kind_role.keys().map(|(k, _)| k.clone()));
        kind_set.extend(self.server_kind_lag.keys().map(|(_, k)| k.clone()));
        kind_set.extend(self.server_kind_role.keys().map(|(_, k, _)| k.clone()));
        let kinds: Vec<String> = kind_set.into_iter().collect();

        let mut role_set: BTreeSet<String> = self.global_role.keys().cloned().collect();
        role_set.extend(self.kind_role.keys().map(|(_, r)| r.clone()));
        role_set.extend(self.server_kind_role.keys().map(|(_, _, r)| r.clone()));
        role_set.extend(self.project_role.keys().map(|(_, r)| r.clone()));
        role_set.extend(self.user_role_offset.keys().map(|(_, r)| r.clone()));
        let roles: Vec<String> = role_set.into_iter().collect();

        let mut server_set: BTreeSet<String> = self
            .server_kind_lag
            .keys()
            .map(|(s, _)| s.clone())
            .collect();
        server_set.extend(self.server_kind_role.keys().map(|(s, _, _)| s.clone()));
        let servers: Vec<String> = server_set.into_iter().collect();

        let mut project_set: BTreeSet<String> = self.project_lag.keys().cloned().collect();
        project_set.extend(self.project_role.keys().map(|(p, _)| p.clone()));
        let projects: Vec<String> = project_set.into_iter().collect();

        let user_set: BTreeSet<String> = self
            .user_role_offset
            .keys()
            .map(|(u, _)| u.clone())
            .collect();
        let users: Vec<String> = user_set.into_iter().collect();

        let mut out = Vec::new();
        out.extend_from_slice(STMP_MAGIC);
        out.extend_from_slice(&STMP_VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&(self.weights.len() as u16).to_le_bytes());
        out.extend_from_slice(&(kinds.len() as u16).to_le_bytes());
        out.extend_from_slice(&(roles.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // reserved
        out.extend_from_slice(&(servers.len() as u32).to_le_bytes());
        out.extend_from_slice(&(projects.len() as u32).to_le_bytes());
        out.extend_from_slice(&(users.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.global_lag.count.to_le_bytes());

        for v in [
            self.global_lag.p50,
            self.global_lag.p80,
            self.global_lag.spread,
            self.residual_q25,
            self.residual_q50,
            self.residual_q80,
        ] {
            out.extend_from_slice(&(v as f32).to_le_bytes());
        }
        for &w in &self.weights {
            out.extend_from_slice(&(w as f32).to_le_bytes());
        }

        let kind_idx = write_str_table(&mut out, &kinds)?;
        let role_idx = write_str_table(&mut out, &roles)?;
        let srv_idx = write_str_table(&mut out, &servers)?;
        let prj_idx = write_str_table(&mut out, &projects)?;
        let usr_idx = write_str_table(&mut out, &users)?;

        for k in &kinds {
            write_stat(&mut out, self.kind_lag.get(k));
        }
        for p in &projects {
            write_stat(&mut out, self.project_lag.get(p));
        }
        for r in &roles {
            write_stat(&mut out, self.global_role.get(r));
        }

        let mut sk_lag_keys: Vec<_> = self.server_kind_lag.keys().collect();
        sk_lag_keys.sort();
        out.extend_from_slice(&(sk_lag_keys.len() as u32).to_le_bytes());
        for (s, k) in sk_lag_keys {
            out.extend_from_slice(&(srv_idx[s] as u32).to_le_bytes());
            out.extend_from_slice(&(kind_idx[k] as u16).to_le_bytes());
            write_stat(&mut out, self.server_kind_lag.get(&(s.clone(), k.clone())));
        }

        let mut kind_role_keys: Vec<_> = self.kind_role.keys().collect();
        kind_role_keys.sort();
        out.extend_from_slice(&(kind_role_keys.len() as u32).to_le_bytes());
        for (k, r) in kind_role_keys {
            out.extend_from_slice(&(kind_idx[k] as u16).to_le_bytes());
            out.extend_from_slice(&(role_idx[r] as u16).to_le_bytes());
            write_stat(&mut out, self.kind_role.get(&(k.clone(), r.clone())));
        }

        let mut skr_keys: Vec<_> = self.server_kind_role.keys().collect();
        skr_keys.sort();
        out.extend_from_slice(&(skr_keys.len() as u32).to_le_bytes());
        for (s, k, r) in skr_keys {
            out.extend_from_slice(&(srv_idx[s] as u32).to_le_bytes());
            out.extend_from_slice(&(kind_idx[k] as u16).to_le_bytes());
            out.extend_from_slice(&(role_idx[r] as u16).to_le_bytes());
            write_stat(
                &mut out,
                self.server_kind_role
                    .get(&(s.clone(), k.clone(), r.clone())),
            );
        }

        let mut prj_role_keys: Vec<_> = self.project_role.keys().collect();
        prj_role_keys.sort();
        out.extend_from_slice(&(prj_role_keys.len() as u32).to_le_bytes());
        for (p, r) in prj_role_keys {
            out.extend_from_slice(&(prj_idx[p] as u32).to_le_bytes());
            out.extend_from_slice(&(role_idx[r] as u16).to_le_bytes());
            write_stat(&mut out, self.project_role.get(&(p.clone(), r.clone())));
        }

        let mut usr_role_keys: Vec<_> = self.user_role_offset.keys().collect();
        usr_role_keys.sort();
        out.extend_from_slice(&(usr_role_keys.len() as u32).to_le_bytes());
        for (u, r) in usr_role_keys {
            out.extend_from_slice(&(usr_idx[u] as u32).to_le_bytes());
            out.extend_from_slice(&(role_idx[r] as u16).to_le_bytes());
            let off = self.user_role_offset[&(u.clone(), r.clone())];
            out.extend_from_slice(&to_i16_milli(off).to_le_bytes());
        }

        Ok(out)
    }

    /// Parse a packed `STMP` v3 binary buffer into memory.
    pub fn from_stmp(bytes: &[u8]) -> Result<Self, ModelError> {
        if bytes.len() < HEADER_SIZE {
            return Err(ModelError::Truncated("header"));
        }
        let mut cur = Cursor::new(bytes);
        let magic = cur.take(4, "magic")?;
        if magic != STMP_MAGIC {
            return Err(ModelError::InvalidMagic);
        }
        let version = cur.read_u16("version")?;
        if version != STMP_VERSION {
            return Err(ModelError::UnsupportedVersion(version));
        }
        let _flags = cur.read_u16("flags")?;
        let n_weights = usize::from(cur.read_u16("n_weights")?);
        let n_kinds = usize::from(cur.read_u16("n_kinds")?);
        let n_roles = usize::from(cur.read_u16("n_roles")?);
        let _reserved = cur.read_u16("reserved")?;
        let n_servers = cur.read_u32("n_servers")? as usize;
        let n_projects = cur.read_u32("n_projects")? as usize;
        let n_users = cur.read_u32("n_users")? as usize;
        let global_count = cur.read_u32("global_count")?;

        let global_p50 = cur.read_f32("global_p50")?;
        let global_p80 = cur.read_f32("global_p80")?;
        let global_spread = cur.read_f32("global_spread")?;
        let residual_q25 = cur.read_f32("residual_q25")?;
        let residual_q50 = cur.read_f32("residual_q50")?;
        let residual_q80 = cur.read_f32("residual_q80")?;
        let mut weights = Vec::with_capacity(n_weights);
        for _ in 0..n_weights {
            weights.push(cur.read_f32("weight")?);
        }

        let kinds = cur.read_str_table(n_kinds, "kinds")?;
        let roles = cur.read_str_table(n_roles, "roles")?;
        let servers = cur.read_str_table(n_servers, "servers")?;
        let projects = cur.read_str_table(n_projects, "projects")?;
        let users = cur.read_str_table(n_users, "users")?;

        let kind_lag = cur.read_dense(&kinds)?;
        let project_lag = cur.read_dense(&projects)?;
        let global_role = cur.read_dense(&roles)?;

        let n_sk_lag = cur.read_u32("server_kind_lag_count")? as usize;
        let mut server_kind_lag = HashMap::with_capacity(n_sk_lag);
        for _ in 0..n_sk_lag {
            let s_id = cur.read_u32("server_kind_lag.server_id")? as usize;
            let k_id = usize::from(cur.read_u16("server_kind_lag.kind_id")?);
            let stat = cur.read_stat()?;
            let s = servers
                .get(s_id)
                .ok_or(ModelError::InvalidIndex("server_kind_lag.server_id"))?;
            let k = kinds
                .get(k_id)
                .ok_or(ModelError::InvalidIndex("server_kind_lag.kind_id"))?;
            if let Some(stat) = stat {
                server_kind_lag.insert((s.clone(), k.clone()), stat);
            }
        }

        let n_kind_role = cur.read_u32("kind_role_count")? as usize;
        let mut kind_role = HashMap::with_capacity(n_kind_role);
        for _ in 0..n_kind_role {
            let k_id = usize::from(cur.read_u16("kind_role.kind_id")?);
            let r_id = usize::from(cur.read_u16("kind_role.role_id")?);
            let stat = cur.read_stat()?;
            let k = kinds
                .get(k_id)
                .ok_or(ModelError::InvalidIndex("kind_role.kind_id"))?;
            let r = roles
                .get(r_id)
                .ok_or(ModelError::InvalidIndex("kind_role.role_id"))?;
            if let Some(stat) = stat {
                kind_role.insert((k.clone(), r.clone()), stat);
            }
        }

        let n_skr = cur.read_u32("server_kind_role_count")? as usize;
        let mut server_kind_role = HashMap::with_capacity(n_skr);
        for _ in 0..n_skr {
            let s_id = cur.read_u32("server_kind_role.server_id")? as usize;
            let k_id = usize::from(cur.read_u16("server_kind_role.kind_id")?);
            let r_id = usize::from(cur.read_u16("server_kind_role.role_id")?);
            let stat = cur.read_stat()?;
            let s = servers
                .get(s_id)
                .ok_or(ModelError::InvalidIndex("server_kind_role.server_id"))?;
            let k = kinds
                .get(k_id)
                .ok_or(ModelError::InvalidIndex("server_kind_role.kind_id"))?;
            let r = roles
                .get(r_id)
                .ok_or(ModelError::InvalidIndex("server_kind_role.role_id"))?;
            if let Some(stat) = stat {
                server_kind_role.insert((s.clone(), k.clone(), r.clone()), stat);
            }
        }

        let n_project_role = cur.read_u32("project_role_count")? as usize;
        let mut project_role = HashMap::with_capacity(n_project_role);
        for _ in 0..n_project_role {
            let p_id = cur.read_u32("project_role.project_id")? as usize;
            let r_id = usize::from(cur.read_u16("project_role.role_id")?);
            let stat = cur.read_stat()?;
            let p = projects
                .get(p_id)
                .ok_or(ModelError::InvalidIndex("project_role.project_id"))?;
            let r = roles
                .get(r_id)
                .ok_or(ModelError::InvalidIndex("project_role.role_id"))?;
            if let Some(stat) = stat {
                project_role.insert((p.clone(), r.clone()), stat);
            }
        }

        let n_user_offset = cur.read_u32("user_role_offset_count")? as usize;
        let mut user_role_offset = HashMap::with_capacity(n_user_offset);
        for _ in 0..n_user_offset {
            let u_id = cur.read_u32("user_role_offset.user_id")? as usize;
            let r_id = usize::from(cur.read_u16("user_role_offset.role_id")?);
            let off_m = cur.read_i16("user_role_offset.offset")?;
            let u = users
                .get(u_id)
                .ok_or(ModelError::InvalidIndex("user_role_offset.user_id"))?;
            let r = roles
                .get(r_id)
                .ok_or(ModelError::InvalidIndex("user_role_offset.role_id"))?;
            user_role_offset.insert((u.clone(), r.clone()), f64::from(off_m) / MILLI_SCALE);
        }

        if cur.pos != bytes.len() {
            return Err(ModelError::TrailingBytes(bytes.len() - cur.pos));
        }

        Ok(Self {
            weights,
            residual_q25,
            residual_q50,
            residual_q80,
            global_lag: LogStats {
                p50: global_p50,
                p80: global_p80,
                spread: global_spread,
                count: global_count,
            },
            kind_lag,
            server_kind_lag,
            project_lag,
            global_role,
            kind_role,
            server_kind_role,
            project_role,
            user_role_offset,
        })
    }

    /// Number of projects stored in the model.
    pub fn project_count(&self) -> usize {
        self.project_lag.len()
    }

    /// Number of training release samples represented by the global bucket.
    pub fn sample_count(&self) -> u32 {
        self.global_lag.count
    }

    /// Shrinkage chain: `project -> (server, kind) -> kind -> global`.
    fn base_log_lag(
        &self,
        project_id: &str,
        server_id: &str,
        kind: &str,
    ) -> (f64, f64, &'static str) {
        let (mut est, mut spread, mut source) = match self.kind_lag.get(kind) {
            Some(stat) if stat.count >= MIN_BUCKET_SAMPLES => {
                (stat.p50, stat.spread.max(MIN_SPREAD), "kind")
            }
            kind_opt => {
                let mut est = self.global_lag.p50;
                let mut spread = self.global_lag.spread.max(MIN_SPREAD);
                if let Some(stat) = kind_opt {
                    est = shrink_val(est, stat.p50, stat.count, SHRINK_KIND);
                    spread = shrink_val(spread, stat.spread, stat.count, SHRINK_KIND);
                }
                (est, spread, "global")
            }
        };

        if let Some(stat) = self
            .server_kind_lag
            .get(&(server_id.to_string(), kind.to_string()))
        {
            est = shrink_val(est, stat.p50, stat.count, SHRINK_SERVER);
            spread = shrink_val(spread, stat.spread, stat.count, SHRINK_SERVER);
            if stat.count >= MIN_BUCKET_SAMPLES {
                source = "server";
            }
        }
        if let Some(stat) = self.project_lag.get(project_id) {
            est = shrink_val(est, stat.p50, stat.count, SHRINK_PROJECT);
            spread = shrink_val(spread, stat.spread, stat.count, SHRINK_PROJECT);
            if stat.count >= MIN_BUCKET_SAMPLES {
                source = "project";
            }
        }
        (est, spread.max(MIN_SPREAD), source)
    }

    fn sibling_role_median(&self, project_id: &str, server_id: &str, kind: &str) -> (f64, f64) {
        let project_sibs: Vec<(f64, f64)> = self
            .project_role
            .iter()
            .filter(|((p, _), _)| p == project_id)
            .map(|(_, s)| (s.p50, s.p80))
            .collect();
        if let Some(pair) = median_pair(project_sibs) {
            return pair;
        }
        let server_sibs: Vec<(f64, f64)> = self
            .server_kind_role
            .iter()
            .filter(|((s, k, _), _)| s == server_id && k == kind)
            .map(|(_, st)| (st.p50, st.p80))
            .collect();
        if let Some(pair) = median_pair(server_sibs) {
            return pair;
        }
        let kind_sibs: Vec<(f64, f64)> = self
            .kind_role
            .iter()
            .filter(|((k, _), _)| k == kind)
            .map(|(_, s)| (s.p50, s.p80))
            .collect();
        if let Some(pair) = median_pair(kind_sibs) {
            return pair;
        }
        let global_sibs: Vec<(f64, f64)> =
            self.global_role.values().map(|s| (s.p50, s.p80)).collect();
        if let Some(pair) = median_pair(global_sibs) {
            return pair;
        }
        let (base, spread, _) = self.base_log_lag(project_id, server_id, kind);
        let p50 = (base.exp_m1() / 7.0).max(0.05).ln_1p();
        let p80 = ((base + 0.84 * spread).exp_m1() / 7.0).max(0.05).ln_1p();
        (p50, p80)
    }

    /// Estimate how long a single role typically takes (in hours).
    ///
    /// Shrinkage chain: `(project, role) -> (server, kind, role) -> (kind, role) -> global -> sibling`.
    pub fn predict_role_duration(
        &self,
        role: &str,
        project_id: &str,
        server_id: &str,
        project_kind: &str,
        user_id: Option<&str>,
    ) -> RoleEstimate {
        let kind_stat = self
            .kind_role
            .get(&(project_kind.to_string(), role.to_string()));
        let (mut p50, mut p80, mut source) = match kind_stat {
            Some(stat) if stat.count >= MIN_BUCKET_SAMPLES => (stat.p50, stat.p80, "kind"),
            _ => match self.global_role.get(role) {
                Some(global_stat) => {
                    let mut p50 = global_stat.p50;
                    let mut p80 = global_stat.p80;
                    if let Some(stat) = kind_stat {
                        p50 = shrink_val(p50, stat.p50, stat.count, SHRINK_ROLE_KIND);
                        p80 = shrink_val(p80, stat.p80, stat.count, SHRINK_ROLE_KIND);
                    }
                    (p50, p80, "global")
                }
                None => {
                    let (p50, p80) = self.sibling_role_median(project_id, server_id, project_kind);
                    (p50, p80, "fallback")
                }
            },
        };

        if let Some(stat) = self.server_kind_role.get(&(
            server_id.to_string(),
            project_kind.to_string(),
            role.to_string(),
        )) {
            p50 = shrink_val(p50, stat.p50, stat.count, SHRINK_ROLE_SERVER);
            p80 = shrink_val(p80, stat.p80, stat.count, SHRINK_ROLE_SERVER);
            if stat.count >= MIN_BUCKET_SAMPLES {
                source = "server";
            }
        }
        if let Some(stat) = self
            .project_role
            .get(&(project_id.to_string(), role.to_string()))
        {
            p50 = shrink_val(p50, stat.p50, stat.count, SHRINK_ROLE_PROJECT);
            p80 = shrink_val(p80, stat.p80, stat.count, SHRINK_ROLE_PROJECT);
            if stat.count >= MIN_BUCKET_SAMPLES {
                source = "project";
            }
        }
        if let Some(uid) = user_id
            && let Some(&offset) = self
                .user_role_offset
                .get(&(uid.to_string(), role.to_string()))
        {
            let clamped = offset.clamp(-0.75, 0.75);
            p50 += clamped;
            p80 += clamped;
        }

        let p50_hours = p50.max(0.0).exp_m1().max(0.05);
        let p80_hours = p80.max(0.0).exp_m1().max(p50_hours);
        RoleEstimate {
            p50_hours,
            p80_hours,
            source,
        }
    }

    /// Predict release lag quantiles (`p25`, `p50`, `p80` in hours from `scheduled_at`).
    pub fn predict_release_lag(&self, f: &ReleaseFeatures<'_>) -> ReleasePrediction {
        let (base, spread, source) = self.base_log_lag(f.project_id, f.server_id, f.project_kind);
        let features = feature_array(f);

        let lin: f64 = self.weights.iter().zip(features).map(|(w, x)| w * x).sum();
        let center = base + LINEAR_SCALE * lin;

        let mut p25 = (center + spread * self.residual_q25).max(0.0).exp_m1();
        let mut p50 = (center + spread * self.residual_q50).max(0.0).exp_m1();
        let mut p80 = (center + spread * self.residual_q80).max(0.0).exp_m1();

        if !f.remaining_roles.is_empty() && f.elapsed_hours > 0.0 {
            let mut rem_50 = 0.0;
            let mut rem_80 = 0.0;
            for &(role_key, uid) in f.remaining_roles {
                let est = self.predict_role_duration(
                    role_key,
                    f.project_id,
                    f.server_id,
                    f.project_kind,
                    uid,
                );
                rem_50 += est.p50_hours;
                rem_80 += est.p80_hours;
            }
            p25 = p25.max(f.elapsed_hours + rem_50 * 0.65);
            p50 = p50.max(f.elapsed_hours + rem_50);
            p80 = p80.max(f.elapsed_hours + rem_80);
        }

        p25 = p25.min(p50);
        p80 = p80.max(p50);
        ReleasePrediction {
            p25_hours: p25,
            p50_hours: p50,
            p80_hours: p80,
            source,
        }
    }
}

/// Thread-safe, hot-reloadable container for the active [`ReleaseModel`].
#[derive(Debug, Default)]
pub struct PredictorHolder {
    inner: RwLock<Option<Arc<ReleaseModel>>>,
}

impl PredictorHolder {
    /// Get a cheap snapshot of the currently loaded model, if any.
    pub fn get(&self) -> Option<Arc<ReleaseModel>> {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Atomically replace (or clear) the active model.
    pub fn set(&self, model: Option<ReleaseModel>) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        *guard = model.map(Arc::new);
    }
}

/// Shared handle placed in GraphQL context and passed to the file watcher task.
pub type SharedPredictor = Arc<PredictorHolder>;

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_stmp() -> Vec<u8> {
        let mut model = ReleaseModel::empty();
        model.weights = vec![0.0; N_FEATURES];
        model.weights[8] = 0.5; // has_delay_reason
        model.residual_q25 = -0.5;
        model.residual_q50 = 0.0;
        model.residual_q80 = 0.7;
        model.global_lag = LogStats {
            p50: 3.0,
            p80: 3.8,
            spread: 0.5,
            count: 50,
        };
        model.kind_lag.insert(
            "series".into(),
            LogStats {
                p50: 3.0,
                p80: 3.8,
                spread: 0.5,
                count: 50,
            },
        );
        model.global_role.insert(
            "QC".into(),
            LogStats {
                p50: 1.5,
                p80: 2.0,
                spread: 0.3,
                count: 40,
            },
        );
        model.to_stmp().unwrap()
    }

    #[test]
    fn parses_stmp_v3_and_predicts_with_live_floor() {
        let model = ReleaseModel::from_stmp(&build_minimal_stmp()).unwrap();
        assert_eq!(model.sample_count(), 50);

        let role = model.predict_role_duration("QC", "p", "s", "series", None);
        assert_eq!(role.source, "global");
        assert!((role.p50_hours - 1.5f64.exp_m1()).abs() < 0.01);

        let base = model.predict_release_lag(&ReleaseFeatures {
            project_id: "p",
            server_id: "s",
            project_kind: "series",
            prev_lag_hours: None,
            prev_med_3_hours: None,
            remaining_ratio: 1.0,
            time_since_last_role_h: None,
            has_delay_reason: false,
            server_workload: 1.0,
            is_collab: false,
            number: 2,
            scheduled_dow: 0,
            scheduled_hour: 12,
            scheduled_month: 2,
            scheduled_day: 10,
            elapsed_hours: 0.0,
            remaining_roles: &[],
        });
        assert_eq!(base.source, "kind");
        assert!(base.p25_hours <= base.p50_hours && base.p50_hours <= base.p80_hours);

        let delayed = model.predict_release_lag(&ReleaseFeatures {
            project_id: "p",
            server_id: "s",
            project_kind: "series",
            prev_lag_hours: None,
            prev_med_3_hours: None,
            remaining_ratio: 1.0,
            time_since_last_role_h: None,
            has_delay_reason: true,
            server_workload: 1.0,
            is_collab: false,
            number: 2,
            scheduled_dow: 0,
            scheduled_hour: 12,
            scheduled_month: 2,
            scheduled_day: 10,
            elapsed_hours: 0.0,
            remaining_roles: &[],
        });
        assert!(delayed.p50_hours > base.p50_hours);

        let live = model.predict_release_lag(&ReleaseFeatures {
            project_id: "p",
            server_id: "s",
            project_kind: "series",
            prev_lag_hours: None,
            prev_med_3_hours: None,
            remaining_ratio: 1.0 / 7.0,
            time_since_last_role_h: None,
            has_delay_reason: false,
            server_workload: 1.0,
            is_collab: false,
            number: 2,
            scheduled_dow: 0,
            scheduled_hour: 12,
            scheduled_month: 2,
            scheduled_day: 10,
            elapsed_hours: 100.0,
            remaining_roles: &[("QC", None)],
        });
        assert!(live.p50_hours >= 100.0 + role.p50_hours - 0.001);
        assert!(live.p80_hours >= 100.0 + role.p80_hours - 0.001);
    }

    #[test]
    fn new_project_uses_server_kind_then_kind_then_global() {
        let mut model = ReleaseModel::empty();
        model.global_lag = LogStats {
            p50: 30.0f64.ln_1p(),
            p80: 50.0f64.ln_1p(),
            spread: 0.5,
            count: 200,
        };
        model.kind_lag.insert(
            "series".into(),
            LogStats {
                p50: 20.0f64.ln_1p(),
                p80: 35.0f64.ln_1p(),
                spread: 0.5,
                count: 150,
            },
        );
        // Fast server for series (6h), slow for games (120h) — must NOT mix
        model.server_kind_lag.insert(
            ("srv_fast".into(), "series".into()),
            LogStats {
                p50: 6.0f64.ln_1p(),
                p80: 10.0f64.ln_1p(),
                spread: 0.4,
                count: 40,
            },
        );
        model.server_kind_lag.insert(
            ("srv_fast".into(), "games".into()),
            LogStats {
                p50: 120.0f64.ln_1p(),
                p80: 180.0f64.ln_1p(),
                spread: 0.4,
                count: 10,
            },
        );

        let feats = |srv: &'static str, kind: &'static str| ReleaseFeatures {
            project_id: "new_project",
            server_id: srv,
            project_kind: kind,
            prev_lag_hours: None,
            prev_med_3_hours: None,
            remaining_ratio: 1.0,
            time_since_last_role_h: None,
            has_delay_reason: false,
            server_workload: 1.0,
            is_collab: false,
            number: 1,
            scheduled_dow: 0,
            scheduled_hour: 12,
            scheduled_month: 2,
            scheduled_day: 10,
            elapsed_hours: 0.0,
            remaining_roles: &[],
        };

        // Existing server + known kind -> uses `(server, kind)`
        let existing = model.predict_release_lag(&feats("srv_fast", "series"));
        assert_eq!(existing.source, "server");
        assert!(existing.p50_hours < 12.0, "got {}", existing.p50_hours);

        // Brand-new server + known kind -> uses `kind`
        let new_srv = model.predict_release_lag(&feats("srv_new", "series"));
        assert_eq!(new_srv.source, "kind");
        assert!(
            (new_srv.p50_hours - 20.0).abs() < 1.0,
            "got {}",
            new_srv.p50_hours
        );

        // Brand-new server + brand-new kind -> uses `global`
        let new_kind = model.predict_release_lag(&feats("srv_new", "visual_novel"));
        assert_eq!(new_kind.source, "global");
        assert!(
            (new_kind.p50_hours - 30.0).abs() < 1.0,
            "got {}",
            new_kind.p50_hours
        );
        // Single-entry kinds do not set the premiere flag (`number == 1`)
        assert!(is_single_entry_kind("games"));
        assert!(is_single_entry_kind("movies"));
        assert!(!is_single_entry_kind("series"));
    }

    #[test]
    fn kind_isolated_roles_and_sibling_fallback() {
        let mut model = ReleaseModel::empty();
        model.global_role.insert(
            "TL".into(),
            LogStats {
                p50: 4.0f64.ln_1p(),
                p80: 8.0f64.ln_1p(),
                spread: 0.5,
                count: 200,
            },
        );
        model.kind_role.insert(
            ("series".into(), "TL".into()),
            LogStats {
                p50: 4.0f64.ln_1p(),
                p80: 8.0f64.ln_1p(),
                spread: 0.5,
                count: 150,
            },
        );
        model.kind_role.insert(
            ("games".into(), "TL".into()),
            LogStats {
                p50: 120.0f64.ln_1p(),
                p80: 180.0f64.ln_1p(),
                spread: 0.5,
                count: 12,
            },
        );
        // Same server does fast series TL (3h) and slow game TL (110h)
        model.server_kind_role.insert(
            ("srv".into(), "series".into(), "TL".into()),
            LogStats {
                p50: 3.0f64.ln_1p(),
                p80: 6.0f64.ln_1p(),
                spread: 0.4,
                count: 50,
            },
        );
        model.server_kind_role.insert(
            ("srv".into(), "games".into(), "TL".into()),
            LogStats {
                p50: 110.0f64.ln_1p(),
                p80: 160.0f64.ln_1p(),
                spread: 0.4,
                count: 20,
            },
        );

        let game_tl = model.predict_role_duration("TL", "new_game", "srv", "games", None);
        assert_eq!(game_tl.source, "server");
        assert!(game_tl.p50_hours > 100.0, "got {}", game_tl.p50_hours);

        let series_tl = model.predict_role_duration("TL", "new_series", "srv", "series", None);
        assert_eq!(series_tl.source, "server");
        assert!(series_tl.p50_hours < 5.0, "got {}", series_tl.p50_hours);

        // Unseen custom role on a game uses sibling role median in `(server, games)`, not `series`
        let game_kfx = model.predict_role_duration("KFX", "new_game", "srv", "games", None);
        assert_eq!(game_kfx.source, "fallback");
        assert!(game_kfx.p50_hours > 100.0, "got {}", game_kfx.p50_hours);
    }

    #[test]
    fn rejects_bad_stmp_buffers() {
        assert_eq!(
            ReleaseModel::from_stmp(b"tiny").unwrap_err(),
            ModelError::Truncated("header")
        );
        let mut bad = build_minimal_stmp();
        bad[0] = b'X';
        assert_eq!(
            ReleaseModel::from_stmp(&bad).unwrap_err(),
            ModelError::InvalidMagic
        );
        let mut bad_ver = build_minimal_stmp();
        bad_ver[4] = 2; // v2 rejected now that v3 is required
        assert_eq!(
            ReleaseModel::from_stmp(&bad_ver).unwrap_err(),
            ModelError::UnsupportedVersion(2)
        );
        let mut extra = build_minimal_stmp();
        extra.push(0);
        assert_eq!(
            ReleaseModel::from_stmp(&extra).unwrap_err(),
            ModelError::TrailingBytes(1)
        );
    }

    #[test]
    fn holder_swaps_atomically() {
        let holder = PredictorHolder::default();
        assert!(holder.get().is_none());
        let model = ReleaseModel::from_stmp(&build_minimal_stmp()).unwrap();
        holder.set(Some(model));
        assert_eq!(holder.get().unwrap().sample_count(), 50);
        holder.set(None);
        assert!(holder.get().is_none());
    }

    #[test]
    fn fit_export_and_reload_round_trip() {
        let mut releases = Vec::new();
        let mut roles = Vec::new();
        for i in 0..80u64 {
            let num = (i % 12) + 1;
            let has_delay = i % 7 == 0;
            let lag = if has_delay {
                40.0
            } else {
                14.0 + (i % 5) as f64 * 2.0
            };
            let prj = format!("prj_{}", i % 4);
            let srv = format!("srv_{}", i % 2);
            releases.push(ReleaseRow {
                project_id: prj.clone(),
                server_id: srv.clone(),
                project_kind: "series".into(),
                number: num,
                scheduled_unix: 1_767_225_600 + (i as i64) * 86_400,
                lag_hours: lag,
                is_batch_drop: false,
                is_collab: i % 3 == 0,
                scheduled_dow: (i % 7) as u8,
                scheduled_hour: 18,
                scheduled_month: 1,
                scheduled_day: ((i % 28) + 1) as u8,
                roles_total: 2,
                roles_done: (i % 2) as usize,
                time_since_last_role_h: if i % 2 == 1 { Some(2.0) } else { None },
                has_delay_reason: has_delay,
                server_workload: 3.0,
                prev_lag_hours: if num > 1 { Some(16.0) } else { None },
                prev_med_3_hours: if num > 1 { Some(15.0) } else { None },
            });
            roles.push(RoleRow {
                project_id: prj.clone(),
                server_id: srv.clone(),
                project_kind: "series".into(),
                number: num,
                role: "TL".into(),
                user_id: Some("usr_1".into()),
                duration_hours: lag * 0.6,
            });
            roles.push(RoleRow {
                project_id: prj,
                server_id: srv,
                project_kind: "series".into(),
                number: num,
                role: "QC".into(),
                user_id: Some("usr_2".into()),
                duration_hours: lag * 0.4,
            });
        }

        let model = fit_model(
            &releases[..56],
            &roles,
            &releases[56..68],
            FitOptions::default(),
        );
        let metrics = evaluate(&model, &releases[..68], &releases[68..]);
        assert_eq!(metrics.count, 12);
        assert!(metrics.model_mae <= metrics.baseline_mae + 5.0);

        let bytes = model.to_stmp().unwrap();
        let reloaded = ReleaseModel::from_stmp(&bytes).unwrap();
        assert_eq!(reloaded.sample_count(), model.sample_count());
        assert_eq!(reloaded.project_count(), model.project_count());

        let feats = ReleaseFeatures {
            project_id: "prj_0",
            server_id: "srv_0",
            project_kind: "series",
            prev_lag_hours: Some(16.0),
            prev_med_3_hours: Some(15.0),
            remaining_ratio: 0.5,
            time_since_last_role_h: Some(2.0),
            has_delay_reason: false,
            server_workload: 3.0,
            is_collab: false,
            number: 4,
            scheduled_dow: 2,
            scheduled_hour: 18,
            scheduled_month: 1,
            scheduled_day: 10,
            elapsed_hours: 0.0,
            remaining_roles: &[],
        };
        let a = model.predict_release_lag(&feats);
        let b = reloaded.predict_release_lag(&feats);
        assert!((a.p50_hours - b.p50_hours).abs() < 0.05);
        assert!(a.p25_hours <= a.p50_hours && a.p50_hours <= a.p80_hours);
    }
}
