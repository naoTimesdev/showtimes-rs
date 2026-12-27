"""Pure-math, Rust-portable release-time and per-role duration predictor.

Uses zero ML frameworks at inference:
  1. Hierarchical Empirical Bayes shrinkage for per-role durations (P50 / P80) and spread.
  2. Recency-weighted closed-form Ridge regression on `log1p(lag_hours)` residual over the
     hierarchical baseline (with cyclical time, momentum/trend, stall time, premiere, season).
  3. Per-bucket spread + held-out conformal residual quantiles (P25 / P50 / P80 intervals).

Everything serializes to a compact little-endian `.stmp` binary file (or `.json` for debugging)
that Rust can evaluate in microseconds with only `f64::ln_1p`, `f64::exp_m1`, `sin`/`cos`,
`HashMap` lookups, and a 17-element dot product.
"""

from __future__ import annotations

import json
import math
import struct
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

import numpy as np
import pandas as pd

# Fixed feature order shared verbatim between Python and a future Rust port.
FEATURE_NAMES: tuple[str, ...] = (
    "intercept",
    "has_prev_lag",
    "prev_log_lag",
    "prev_log_med_3",
    "prev_trend",
    "remaining_ratio",
    "has_time_since_role",
    "log_time_since_role",
    "has_delay_reason",
    "log_workload",
    "is_collab",
    "is_premiere",
    "is_season_start",
    "dow_sin",
    "dow_cos",
    "hour_sin",
    "hour_cos",
)

# Packed binary format ("STMP" = ShowTimes Model Pack, little-endian, zero external deps).
STMP_MAGIC = b"STMP"
STMP_VERSION = 3
STMP_HEADER = struct.Struct("<4sHHHHHHIIII")
STMP_STAT = struct.Struct("<HHHH")           # (p50_milli, p80_milli, spread_milli, count) -> 8 bytes
STMP_SERVER_KIND = struct.Struct("<IH")      # (server_id, kind_id) + STMP_STAT -> 14 bytes
STMP_KIND_ROLE = struct.Struct("<HH")        # (kind_id, role_id) + STMP_STAT -> 12 bytes
STMP_SERVER_KIND_ROLE = struct.Struct("<IHH")# (server_id, kind_id, role_id) + STMP_STAT -> 16 bytes
STMP_OWNER_ROLE = struct.Struct("<IH")       # (owner_id, role_id) + STMP_STAT -> 14 bytes
STMP_USER_OFFSET = struct.Struct("<IHh")     # (user_id, role_id, offset_milli) -> 8 bytes
MILLI_SCALE = 1000.0
MIN_SPREAD = 0.15
MIN_BUCKET_SAMPLES = 3

# Shrinkage strengths (higher = require more samples before trusting the narrower bucket).
SHRINK_KIND = 10.0
SHRINK_SERVER = 6.0
SHRINK_PROJECT = 4.0
SHRINK_ROLE_KIND = 8.0
SHRINK_ROLE_SERVER = 5.0
SHRINK_ROLE_PROJECT = 3.0
SHRINK_USER_ROLE = 5.0
DEFAULT_HALF_LIFE_DAYS = 60.0
TAU = 2.0 * math.pi


def _to_u16_milli(value: float) -> int:
    return max(0, min(65535, round(value * MILLI_SCALE)))


def _to_i16_milli(value: float) -> int:
    return max(-32768, min(32767, round(value * MILLI_SCALE)))


def _to_u16_count(count: int) -> int:
    return max(0, min(65535, count))


def _write_str_table(out: bytearray, items: list[str]) -> dict[str, int]:
    index: dict[str, int] = {}
    for i, text in enumerate(items):
        encoded = text.encode("utf-8")
        if len(encoded) > 255:
            raise ValueError(f"Dictionary string exceeds 255 bytes: {text!r}")
        out.append(len(encoded))
        out.extend(encoded)
        index[text] = i
    return index


def _read_str_table(buf: memoryview, pos: int, count: int) -> tuple[list[str], int]:
    items: list[str] = []
    for _ in range(count):
        if pos >= len(buf):
            raise ValueError("Truncated STMP string table")
        length = buf[pos]
        pos += 1
        end = pos + length
        if end > len(buf):
            raise ValueError("Truncated STMP string entry")
        items.append(bytes(buf[pos:end]).decode("utf-8"))
        pos = end
    return items, pos


@dataclass
class LogStats:
    """Compact summary of a log1p(hours) distribution (8 bytes packed)."""

    p50: float
    p80: float
    spread: float
    count: int


def _pack_stat(out: bytearray, stat: LogStats | None) -> None:
    if stat is None:
        out.extend(STMP_STAT.pack(0, 0, 0, 0))
    else:
        out.extend(
            STMP_STAT.pack(
                _to_u16_milli(stat.p50),
                _to_u16_milli(stat.p80),
                _to_u16_milli(stat.spread),
                _to_u16_count(stat.count),
            )
        )


def _unpack_stat(buf: memoryview, pos: int) -> tuple[LogStats | None, int]:
    if pos + STMP_STAT.size > len(buf):
        raise ValueError("Truncated STMP LogStat record")
    p50_m, p80_m, spread_m, count = STMP_STAT.unpack_from(buf, pos)
    pos += STMP_STAT.size
    if count == 0:
        return None, pos
    return (
        LogStats(
            p50=p50_m / MILLI_SCALE,
            p80=p80_m / MILLI_SCALE,
            spread=spread_m / MILLI_SCALE,
            count=count,
        ),
        pos,
    )


@dataclass
class PortableModel:
    """Plain JSON / packed STMP serializable model artifact ready for a direct Rust port."""

    version: int = STMP_VERSION
    feature_names: list[str] = field(default_factory=lambda: list(FEATURE_NAMES))
    weights: list[float] = field(default_factory=list)
    # Standardized conformal residual quantiles: center + local_spread * q{25,50,80}
    residual_q25: float = -0.67
    residual_q50: float = 0.0
    residual_q80: float = 0.84

    global_lag: LogStats = field(default_factory=lambda: LogStats(3.0, 3.7, 0.75, 0))
    kind_lag: dict[str, LogStats] = field(default_factory=dict)
    server_kind_lag: dict[str, LogStats] = field(default_factory=dict)   # key: "{server_id}|{kind}"
    project_lag: dict[str, LogStats] = field(default_factory=dict)

    global_role: dict[str, LogStats] = field(default_factory=dict)
    kind_role: dict[str, LogStats] = field(default_factory=dict)         # key: "{kind}|{role}"
    server_kind_role: dict[str, LogStats] = field(default_factory=dict)  # key: "{server_id}|{kind}|{role}"
    project_role: dict[str, LogStats] = field(default_factory=dict)      # key: "{project_id}|{role}"
    user_role_offset: dict[str, float] = field(default_factory=dict)

    def save(self, path: Path) -> None:
        if path.suffix.lower() in (".stmp", ".bin"):
            self.save_packed(path)
            return
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(asdict(self), indent=2) + "\n", encoding="utf-8")

    def save_packed(self, path: Path) -> None:
        """Write a compact little-endian `.stmp` v3 binary file with interned IDs and fixed-point stats."""
        kinds = sorted(
            {
                *self.kind_lag.keys(),
                *(k.split("|", 1)[0] for k in self.kind_role),
                *(k.split("|", 1)[1] for k in self.server_kind_lag),
                *(k.split("|", 2)[1] for k in self.server_kind_role),
            }
        )
        roles = sorted(
            {
                *self.global_role.keys(),
                *(k.split("|", 1)[1] for k in self.kind_role),
                *(k.split("|", 2)[2] for k in self.server_kind_role),
                *(k.split("|", 1)[1] for k in self.project_role),
                *(k.split("|", 1)[1] for k in self.user_role_offset),
            }
        )
        servers = sorted(
            {
                *(k.split("|", 1)[0] for k in self.server_kind_lag),
                *(k.split("|", 2)[0] for k in self.server_kind_role),
            }
        )
        projects = sorted({*self.project_lag.keys(), *(k.split("|", 1)[0] for k in self.project_role)})
        users = sorted({k.split("|", 1)[0] for k in self.user_role_offset})

        out = bytearray()
        out.extend(
            STMP_HEADER.pack(
                STMP_MAGIC,
                STMP_VERSION,
                0,
                len(self.weights),
                len(kinds),
                len(roles),
                0,
                len(servers),
                len(projects),
                len(users),
                self.global_lag.count,
            )
        )
        scalars = [
            self.global_lag.p50,
            self.global_lag.p80,
            self.global_lag.spread,
            self.residual_q25,
            self.residual_q50,
            self.residual_q80,
            *self.weights,
        ]
        out.extend(struct.pack(f"<{len(scalars)}f", *scalars))

        kind_idx = _write_str_table(out, kinds)
        role_idx = _write_str_table(out, roles)
        srv_idx = _write_str_table(out, servers)
        prj_idx = _write_str_table(out, projects)
        usr_idx = _write_str_table(out, users)

        for kind in kinds:
            _pack_stat(out, self.kind_lag.get(kind))
        for prj in projects:
            _pack_stat(out, self.project_lag.get(prj))
        for role in roles:
            _pack_stat(out, self.global_role.get(role))

        out.extend(struct.pack("<I", len(self.server_kind_lag)))
        for key, stat in sorted(self.server_kind_lag.items()):
            s, k = key.split("|", 1)
            out.extend(STMP_SERVER_KIND.pack(srv_idx[s], kind_idx[k]))
            _pack_stat(out, stat)

        out.extend(struct.pack("<I", len(self.kind_role)))
        for key, stat in sorted(self.kind_role.items()):
            k, r = key.split("|", 1)
            out.extend(STMP_KIND_ROLE.pack(kind_idx[k], role_idx[r]))
            _pack_stat(out, stat)

        out.extend(struct.pack("<I", len(self.server_kind_role)))
        for key, stat in sorted(self.server_kind_role.items()):
            s, k, r = key.split("|", 2)
            out.extend(STMP_SERVER_KIND_ROLE.pack(srv_idx[s], kind_idx[k], role_idx[r]))
            _pack_stat(out, stat)

        out.extend(struct.pack("<I", len(self.project_role)))
        for key, stat in sorted(self.project_role.items()):
            p, r = key.split("|", 1)
            out.extend(STMP_OWNER_ROLE.pack(prj_idx[p], role_idx[r]))
            _pack_stat(out, stat)

        out.extend(struct.pack("<I", len(self.user_role_offset)))
        for key, offset in sorted(self.user_role_offset.items()):
            u, r = key.split("|", 1)
            out.extend(STMP_USER_OFFSET.pack(usr_idx[u], role_idx[r], _to_i16_milli(offset)))

        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(out)

    @classmethod
    def load(cls, path: Path) -> PortableModel:
        if path.suffix.lower() in (".stmp", ".bin"):
            return cls.load_packed(path)
        raw = json.loads(path.read_text(encoding="utf-8"))

        def to_stats_map(data: dict[str, Any]) -> dict[str, LogStats]:
            return {k: LogStats(**v) for k, v in data.items()}

        return cls(
            version=raw["version"],
            feature_names=raw["feature_names"],
            weights=raw["weights"],
            residual_q25=raw["residual_q25"],
            residual_q50=raw["residual_q50"],
            residual_q80=raw["residual_q80"],
            global_lag=LogStats(**raw["global_lag"]),
            kind_lag=to_stats_map(raw["kind_lag"]),
            server_kind_lag=to_stats_map(raw.get("server_kind_lag", {})),
            project_lag=to_stats_map(raw["project_lag"]),
            global_role=to_stats_map(raw["global_role"]),
            kind_role=to_stats_map(raw["kind_role"]),
            server_kind_role=to_stats_map(raw.get("server_kind_role", {})),
            project_role=to_stats_map(raw["project_role"]),
            user_role_offset=raw["user_role_offset"],
        )

    @classmethod
    def load_packed(cls, path: Path) -> PortableModel:
        """Load a packed `.stmp` v2 binary artifact."""
        buf = memoryview(path.read_bytes())
        if len(buf) < STMP_HEADER.size:
            raise ValueError("File is smaller than STMP header")
        (
            magic,
            version,
            _flags,
            n_weights,
            n_kinds,
            n_roles,
            _reserved,
            n_servers,
            n_projects,
            n_users,
            global_count,
        ) = STMP_HEADER.unpack_from(buf, 0)
        if magic != STMP_MAGIC or version != STMP_VERSION:
            raise ValueError(f"Unsupported STMP file (magic={magic!r}, version={version})")
        pos = STMP_HEADER.size

        scalar_fmt = struct.Struct(f"<{6 + n_weights}f")
        if pos + scalar_fmt.size > len(buf):
            raise ValueError("Truncated STMP scalars")
        scalars = scalar_fmt.unpack_from(buf, pos)
        pos += scalar_fmt.size
        global_p50, global_p80, global_spread, q25, q50, q80 = scalars[:6]
        weights = list(scalars[6:])

        kinds, pos = _read_str_table(buf, pos, n_kinds)
        roles, pos = _read_str_table(buf, pos, n_roles)
        servers, pos = _read_str_table(buf, pos, n_servers)
        projects, pos = _read_str_table(buf, pos, n_projects)
        users, pos = _read_str_table(buf, pos, n_users)

        def read_dense(keys: list[str]) -> dict[str, LogStats]:
            nonlocal pos
            table: dict[str, LogStats] = {}
            for key in keys:
                stat, pos = _unpack_stat(buf, pos)
                if stat is not None:
                    table[key] = stat
            return table

        kind_lag = read_dense(kinds)
        project_lag = read_dense(projects)
        global_role = read_dense(roles)

        def read_u32() -> int:
            nonlocal pos
            if pos + 4 > len(buf):
                raise ValueError("Truncated STMP count")
            val = struct.unpack_from("<I", buf, pos)[0]
            pos += 4
            return val

        server_kind_lag: dict[str, LogStats] = {}
        for _ in range(read_u32()):
            s_id, k_id = STMP_SERVER_KIND.unpack_from(buf, pos)
            pos += STMP_SERVER_KIND.size
            stat, pos = _unpack_stat(buf, pos)
            if stat is not None:
                server_kind_lag[f"{servers[s_id]}|{kinds[k_id]}"] = stat

        kind_role: dict[str, LogStats] = {}
        for _ in range(read_u32()):
            k_id, r_id = STMP_KIND_ROLE.unpack_from(buf, pos)
            pos += STMP_KIND_ROLE.size
            stat, pos = _unpack_stat(buf, pos)
            if stat is not None:
                kind_role[f"{kinds[k_id]}|{roles[r_id]}"] = stat

        server_kind_role: dict[str, LogStats] = {}
        for _ in range(read_u32()):
            s_id, k_id, r_id = STMP_SERVER_KIND_ROLE.unpack_from(buf, pos)
            pos += STMP_SERVER_KIND_ROLE.size
            stat, pos = _unpack_stat(buf, pos)
            if stat is not None:
                server_kind_role[f"{servers[s_id]}|{kinds[k_id]}|{roles[r_id]}"] = stat

        project_role: dict[str, LogStats] = {}
        for _ in range(read_u32()):
            p_id, r_id = STMP_OWNER_ROLE.unpack_from(buf, pos)
            pos += STMP_OWNER_ROLE.size
            stat, pos = _unpack_stat(buf, pos)
            if stat is not None:
                project_role[f"{projects[p_id]}|{roles[r_id]}"] = stat

        user_role_offset: dict[str, float] = {}
        for _ in range(read_u32()):
            u_id, r_id, off_m = STMP_USER_OFFSET.unpack_from(buf, pos)
            pos += STMP_USER_OFFSET.size
            user_role_offset[f"{users[u_id]}|{roles[r_id]}"] = off_m / MILLI_SCALE

        if pos != len(buf):
            raise ValueError(f"Trailing bytes in STMP file ({len(buf) - pos} extra)")

        return cls(
            version=version,
            feature_names=list(FEATURE_NAMES[: len(weights)]),
            weights=weights,
            residual_q25=q25,
            residual_q50=q50,
            residual_q80=q80,
            global_lag=LogStats(p50=global_p50, p80=global_p80, spread=global_spread, count=global_count),
            kind_lag=kind_lag,
            server_kind_lag=server_kind_lag,
            project_lag=project_lag,
            global_role=global_role,
            kind_role=kind_role,
            server_kind_role=server_kind_role,
            project_role=project_role,
            user_role_offset=user_role_offset,
        )


def _log_stats(values: np.ndarray) -> LogStats:
    p50 = float(np.quantile(values, 0.50))
    p80 = float(np.quantile(values, 0.80))
    mad = float(np.median(np.abs(values - p50)))
    spread = max(MIN_SPREAD, 1.4826 * mad)
    return LogStats(p50=p50, p80=p80, spread=spread, count=int(len(values)))


def _shrink_value(prior: float, value: float, count: int, strength: float) -> float:
    weight = count / (count + strength)
    return weight * value + (1.0 - weight) * prior


def _shrink(prior: float, stats: LogStats | None, strength: float) -> float:
    return prior if stats is None or stats.count == 0 else _shrink_value(prior, stats.p50, stats.count, strength)


def _shrink_p80(prior: float, stats: LogStats | None, strength: float) -> float:
    return prior if stats is None or stats.count == 0 else _shrink_value(prior, stats.p80, stats.count, strength)


def _shrink_spread(prior: float, stats: LogStats | None, strength: float) -> float:
    return prior if stats is None or stats.count == 0 else _shrink_value(prior, stats.spread, stats.count, strength)


def base_log_lag(model: PortableModel, project_id: str, server_id: str, kind: str) -> tuple[float, float, str]:
    """Return `(base_p50_log, local_spread_log, source)` for `project -> (server, kind) -> kind -> global`."""
    k = model.kind_lag.get(kind)
    if k is not None and k.count >= MIN_BUCKET_SAMPLES:
        est, spread, source = k.p50, max(MIN_SPREAD, k.spread), "kind"
    else:
        est = model.global_lag.p50
        spread = max(MIN_SPREAD, model.global_lag.spread)
        source = "global"
        if k is not None:
            est = _shrink(est, k, SHRINK_KIND)
            spread = _shrink_spread(spread, k, SHRINK_KIND)

    sk = model.server_kind_lag.get(f"{server_id}|{kind}")
    if sk is not None:
        est = _shrink(est, sk, SHRINK_SERVER)
        spread = _shrink_spread(spread, sk, SHRINK_SERVER)
        if sk.count >= MIN_BUCKET_SAMPLES:
            source = "server"

    p = model.project_lag.get(project_id)
    if p is not None:
        est = _shrink(est, p, SHRINK_PROJECT)
        spread = _shrink_spread(spread, p, SHRINK_PROJECT)
        if p.count >= MIN_BUCKET_SAMPLES:
            source = "project"

    return est, max(MIN_SPREAD, spread), source


SINGLE_ENTRY_KINDS = frozenset({"movies", "books", "games", "visual_novel"})


def _feature_vector(
    *,
    prev_lag_hours: float | None,
    prev_med_3_hours: float | None,
    remaining_ratio: float,
    time_since_last_role_h: float | None,
    has_delay_reason: bool,
    server_workload: float,
    is_collab: bool,
    number: int,
    project_kind: str = "",
    scheduled_dow: int,
    scheduled_hour: int,
    scheduled_month: int,
    scheduled_day: int,
) -> list[float]:
    has_prev = prev_lag_hours is not None and math.isfinite(prev_lag_hours) and prev_lag_hours >= 0.0
    prev_log = math.log1p(prev_lag_hours) if has_prev else 0.0

    has_med3 = prev_med_3_hours is not None and math.isfinite(prev_med_3_hours) and prev_med_3_hours >= 0.0
    med3_log = math.log1p(prev_med_3_hours) if has_med3 else prev_log
    trend = max(-2.0, min(2.0, prev_log - med3_log)) if (has_prev and has_med3) else 0.0

    has_since = time_since_last_role_h is not None and math.isfinite(time_since_last_role_h) and time_since_last_role_h >= 0.0
    log_since = math.log1p(time_since_last_role_h) if has_since else 0.0

    is_season_start = 1.0 if (scheduled_month in (1, 4, 7, 10) and scheduled_day <= 21) else 0.0
    dow_angle = TAU * (scheduled_dow % 7) / 7.0
    hour_angle = TAU * (scheduled_hour % 24) / 24.0

    return [
        1.0,
        1.0 if has_prev else 0.0,
        prev_log,
        med3_log,
        trend,
        float(max(0.0, min(1.0, remaining_ratio))),
        1.0 if has_since else 0.0,
        log_since,
        1.0 if has_delay_reason else 0.0,
        math.log1p(max(server_workload, 0.0)),
        1.0 if is_collab else 0.0,
        1.0 if (number == 1 and project_kind not in SINGLE_ENTRY_KINDS) else 0.0,
        is_season_start,
        math.sin(dow_angle),
        math.cos(dow_angle),
        math.sin(hour_angle),
        math.cos(hour_angle),
    ]


def _row_features_from_record(rec: Any) -> list[float]:
    sched = pd.Timestamp(rec.scheduled_at)
    prev_val = getattr(rec, "prev_lag_1", np.nan)
    med3_val = getattr(rec, "prev_med_3", np.nan)
    since_val = getattr(rec, "time_since_last_role_h", np.nan)
    roles_total = max(int(rec.roles_total), 1)
    return _feature_vector(
        prev_lag_hours=float(prev_val) if pd.notna(prev_val) else None,
        prev_med_3_hours=float(med3_val) if pd.notna(med3_val) else None,
        remaining_ratio=1.0 - (int(rec.roles_done) / roles_total),
        time_since_last_role_h=float(since_val) if pd.notna(since_val) else None,
        has_delay_reason=bool(rec.has_delay_reason),
        server_workload=float(rec.server_workload),
        is_collab=bool(rec.is_collab),
        number=int(rec.number),
        project_kind=str(rec.project_kind),
        scheduled_dow=int(rec.scheduled_dow),
        scheduled_hour=int(rec.scheduled_hour),
        scheduled_month=int(sched.month),
        scheduled_day=int(sched.day),
    )


def _solve_weighted_ridge(x: np.ndarray, y: np.ndarray, sample_weight: np.ndarray, l2: float = 3.0) -> list[float]:
    """Closed-form recency-weighted Ridge regression (intercept unpenalized)."""
    sw = np.sqrt(sample_weight)[:, None]
    xw = x * sw
    yw = y * np.sqrt(sample_weight)
    reg = np.eye(x.shape[1]) * l2
    reg[0, 0] = 0.0
    weights = np.linalg.solve(xw.T @ xw + reg, xw.T @ yw)
    return [float(w) for w in weights]


def _recency_weights(df: pd.DataFrame, half_life_days: float) -> np.ndarray:
    times = pd.to_datetime(df["scheduled_at"], utc=True)
    max_t = times.max()
    age_days = np.maximum(0.0, (max_t - times).dt.total_seconds().to_numpy(dtype=float) / 86400.0)
    return np.exp(-age_days / max(half_life_days, 1.0))


def calibrate_model(model: PortableModel, calib_df: pd.DataFrame) -> None:
    """Calibrate standardized conformal quantiles `(q25, q50, q80)` on a held-out slice."""
    if calib_df.empty:
        return
    z_scores = np.empty(len(calib_df), dtype=float)
    for idx, rec in enumerate(calib_df.itertuples(index=False)):
        base, spread, _ = base_log_lag(model, str(rec.project_id), str(rec.server_id), str(rec.project_kind))
        feats = _row_features_from_record(rec)
        center = base + 0.65 * sum(w * x for w, x in zip(model.weights, feats, strict=True))
        z_scores[idx] = (math.log1p(float(rec.lag_hours)) - center) / spread

    model.residual_q25 = float(np.quantile(z_scores, 0.25))
    model.residual_q50 = float(np.quantile(z_scores, 0.50))
    model.residual_q80 = float(np.quantile(z_scores, 0.80))


def fit_model(
    releases: pd.DataFrame,
    roles: pd.DataFrame | None = None,
    *,
    calib_df: pd.DataFrame | None = None,
    l2: float = 3.0,
    half_life_days: float = DEFAULT_HALF_LIFE_DAYS,
) -> PortableModel:
    """Fit hierarchical per-role durations, recency-weighted Ridge weights, and calibrated quantiles."""
    clean = releases.loc[
        (~releases["is_batch_drop"].astype(bool))
        & (releases["lag_hours"] > 0)
        & (releases["lag_hours"] <= 24 * 30)
    ].copy()
    if clean.empty:
        return PortableModel(weights=[0.0] * len(FEATURE_NAMES))

    y = np.log1p(clean["lag_hours"].to_numpy(dtype=float))
    model = PortableModel(global_lag=_log_stats(y))

    for kind, grp in clean.groupby("project_kind"):
        model.kind_lag[str(kind)] = _log_stats(np.log1p(grp["lag_hours"].to_numpy(dtype=float)))
    for (srv, kind), grp in clean.groupby(["server_id", "project_kind"]):
        model.server_kind_lag[f"{srv}|{kind}"] = _log_stats(np.log1p(grp["lag_hours"].to_numpy(dtype=float)))
    for prj, grp in clean.groupby("project_id"):
        model.project_lag[str(prj)] = _log_stats(np.log1p(grp["lag_hours"].to_numpy(dtype=float)))

    x_rows: list[list[float]] = []
    residuals_target = np.empty(len(clean), dtype=float)
    for idx, rec in enumerate(clean.itertuples(index=False)):
        base = _shrink(model.global_lag.p50, model.kind_lag.get(str(rec.project_kind)), SHRINK_KIND)
        residuals_target[idx] = math.log1p(float(rec.lag_hours)) - base
        x_rows.append(_row_features_from_record(rec))

    x_mat = np.asarray(x_rows, dtype=float)
    recency = _recency_weights(clean, half_life_days)
    model.weights = _solve_weighted_ridge(x_mat, residuals_target, recency, l2=l2)

    # Calibrate standardized residual quantiles on held-out calibration slice when provided
    calibrate_model(model, calib_df if (calib_df is not None and len(calib_df) >= 20) else clean)

    if roles is not None and not roles.empty:
        r_clean = roles.loc[(roles["duration_hours"] > 0) & (roles["duration_hours"] <= 24 * 21)].copy()
        if not r_clean.empty:
            for role_key, grp in r_clean.groupby("role"):
                model.global_role[str(role_key)] = _log_stats(np.log1p(grp["duration_hours"].to_numpy(dtype=float)))
            for (kind, role_key), grp in r_clean.groupby(["project_kind", "role"]):
                model.kind_role[f"{kind}|{role_key}"] = _log_stats(np.log1p(grp["duration_hours"].to_numpy(dtype=float)))
            for (srv, kind, role_key), grp in r_clean.groupby(["server_id", "project_kind", "role"]):
                model.server_kind_role[f"{srv}|{kind}|{role_key}"] = _log_stats(np.log1p(grp["duration_hours"].to_numpy(dtype=float)))
            for (prj, role_key), grp in r_clean.groupby(["project_id", "role"]):
                model.project_role[f"{prj}|{role_key}"] = _log_stats(np.log1p(grp["duration_hours"].to_numpy(dtype=float)))

            if "user_id" in r_clean.columns:
                assigned = r_clean.dropna(subset=["user_id"])
                for (uid, role_key), grp in assigned.groupby(["user_id", "role"]):
                    diffs: list[float] = []
                    for rec in grp.itertuples(index=False):
                        k_stats = model.kind_role.get(f"{rec.project_kind}|{role_key}")
                        prior = k_stats if (k_stats is not None and k_stats.count >= 3) else model.global_role.get(str(role_key))
                        if prior is not None:
                            diffs.append(math.log1p(float(rec.duration_hours)) - prior.p50)
                    if diffs:
                        w = len(diffs) / (len(diffs) + SHRINK_USER_ROLE)
                        model.user_role_offset[f"{uid}|{role_key}"] = float(max(-0.75, min(0.75, w * float(np.median(diffs)))))

    return model


def _sibling_role_median(model: PortableModel, project_id: str, server_id: str, kind: str) -> tuple[float, float]:
    def med_pair(stats: list[LogStats]) -> tuple[float, float]:
        return float(np.median([s.p50 for s in stats])), float(np.median([s.p80 for s in stats]))

    prj_sibs = [s for key, s in model.project_role.items() if key.startswith(f"{project_id}|")]
    if prj_sibs:
        return med_pair(prj_sibs)
    srv_sibs = [s for key, s in model.server_kind_role.items() if key.startswith(f"{server_id}|{kind}|")]
    if srv_sibs:
        return med_pair(srv_sibs)
    kind_sibs = [s for key, s in model.kind_role.items() if key.startswith(f"{kind}|")]
    if kind_sibs:
        return med_pair(kind_sibs)
    global_sibs = list(model.global_role.values())
    if global_sibs:
        return med_pair(global_sibs)
    base, spread, _ = base_log_lag(model, project_id, server_id, kind)
    return math.log1p(max(0.05, math.expm1(base) / 7.0)), math.log1p(max(0.05, math.expm1(base + 0.84 * spread) / 7.0))


def predict_role_duration(
    model: PortableModel,
    role: str,
    *,
    project_id: str = "",
    server_id: str = "",
    project_kind: str = "",
    user_id: str | None = None,
) -> tuple[float, float, str]:
    """Predict how long one role typically takes: `(p50_hours, p80_hours, source)`."""
    k = model.kind_role.get(f"{project_kind}|{role}")
    if k is not None and k.count >= MIN_BUCKET_SAMPLES:
        p50, p80, source = k.p50, k.p80, "kind"
    else:
        g = model.global_role.get(role)
        if g is not None:
            p50, p80, source = g.p50, g.p80, "global"
            if k is not None:
                p50 = _shrink(p50, k, SHRINK_ROLE_KIND)
                p80 = _shrink_p80(p80, k, SHRINK_ROLE_KIND)
        else:
            p50, p80 = _sibling_role_median(model, project_id, server_id, project_kind)
            source = "fallback"

    skr = model.server_kind_role.get(f"{server_id}|{project_kind}|{role}")
    if skr is not None:
        p50 = _shrink(p50, skr, SHRINK_ROLE_SERVER)
        p80 = _shrink_p80(p80, skr, SHRINK_ROLE_SERVER)
        if skr.count >= MIN_BUCKET_SAMPLES:
            source = "server"

    p = model.project_role.get(f"{project_id}|{role}")
    if p is not None:
        p50 = _shrink(p50, p, SHRINK_ROLE_PROJECT)
        p80 = _shrink_p80(p80, p, SHRINK_ROLE_PROJECT)
        if p.count >= MIN_BUCKET_SAMPLES:
            source = "project"

    if user_id:
        offset = max(-0.75, min(0.75, model.user_role_offset.get(f"{user_id}|{role}", 0.0)))
        p50 += offset
        p80 += offset

    h50 = max(0.05, math.expm1(max(p50, 0.0)))
    h80 = max(h50, math.expm1(max(p80, 0.0)))
    return h50, h80, source


def predict_release_lag(
    model: PortableModel,
    *,
    project_id: str,
    server_id: str,
    project_kind: str,
    prev_lag_hours: float | None = None,
    prev_med_3_hours: float | None = None,
    remaining_ratio: float = 1.0,
    time_since_last_role_h: float | None = None,
    has_delay_reason: bool = False,
    server_workload: float = 1.0,
    is_collab: bool = False,
    number: int = 2,
    scheduled_dow: int = 0,
    scheduled_hour: int = 12,
    scheduled_month: int = 2,
    scheduled_day: int = 15,
    elapsed_hours: float = 0.0,
    remaining_roles: list[tuple[str, str | None]] | None = None,
) -> tuple[float, float, float]:
    """Predict total lag from `scheduled_at`: `(p25_hours, p50_hours, p80_hours)`."""
    base, spread, _ = base_log_lag(model, project_id, server_id, project_kind)
    feats = _feature_vector(
        prev_lag_hours=prev_lag_hours,
        prev_med_3_hours=prev_med_3_hours,
        remaining_ratio=remaining_ratio,
        time_since_last_role_h=time_since_last_role_h,
        has_delay_reason=has_delay_reason,
        server_workload=server_workload,
        is_collab=is_collab,
        number=number,
        project_kind=project_kind,
        scheduled_dow=scheduled_dow,
        scheduled_hour=scheduled_hour,
        scheduled_month=scheduled_month,
        scheduled_day=scheduled_day,
    )
    center = base + 0.65 * sum(w * x for w, x in zip(model.weights, feats, strict=True))

    p25 = math.expm1(max(center + spread * model.residual_q25, 0.0))
    p50 = math.expm1(max(center + spread * model.residual_q50, 0.0))
    p80 = math.expm1(max(center + spread * model.residual_q80, 0.0))

    if remaining_roles is not None and elapsed_hours > 0.0:
        rem_50 = 0.0
        rem_80 = 0.0
        for role_key, uid in remaining_roles:
            r50, r80, _ = predict_role_duration(
                model,
                role_key,
                project_id=project_id,
                server_id=server_id,
                project_kind=project_kind,
                user_id=uid,
            )
            rem_50 += r50
            rem_80 += r80
        p25 = max(p25, elapsed_hours + rem_50 * 0.65)
        p50 = max(p50, elapsed_hours + rem_50)
        p80 = max(p80, elapsed_hours + rem_80)

    p25 = min(p25, p50)
    p80 = max(p80, p50)
    return p25, p50, p80
