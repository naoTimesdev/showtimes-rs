"""Pure-math, Rust-portable release-time and per-role duration predictor.

Uses zero ML frameworks at inference:
  1. Hierarchical Empirical Bayes shrinkage for per-role durations (P50 / P80).
  2. Closed-form Ridge regression on `log1p(lag_hours)` with smooth extrapolation.
  3. Residual quantile offsets (conformal-style calibration) for P25 / P50 / P80 intervals.

Everything serializes to a plain JSON file that Rust can evaluate in microseconds with
only `f64::ln`, `f64::exp`, `HashMap` lookups, and a tiny dot product.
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
    "remaining_ratio",
    "has_delay_reason",
    "log_workload",
    "is_collab",
    "is_weekend",
)

# Packed binary format ("STMP" = ShowTimes Model Pack, little-endian, zero external deps).
STMP_MAGIC = b"STMP"
STMP_VERSION = 1
STMP_HEADER = struct.Struct("<4sHHHHHHIIII")
STMP_STAT = struct.Struct("<HHH")        # (p50_milli, p80_milli, count) -> 6 bytes
STMP_KIND_ROLE = struct.Struct("<HH")    # (kind_id, role_id) + STMP_STAT -> 10 bytes
STMP_OWNER_ROLE = struct.Struct("<IH")   # (owner_id, role_id) + STMP_STAT -> 12 bytes
STMP_USER_OFFSET = struct.Struct("<IHh") # (user_id, role_id, offset_milli) -> 8 bytes
MILLI_SCALE = 1000.0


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


def _pack_stat(out: bytearray, stat: LogStats | None) -> None:
    if stat is None:
        out.extend(STMP_STAT.pack(0, 0, 0))
    else:
        out.extend(STMP_STAT.pack(_to_u16_milli(stat.p50), _to_u16_milli(stat.p80), _to_u16_count(stat.count)))


def _unpack_stat(buf: memoryview, pos: int) -> tuple[LogStats | None, int]:
    if pos + STMP_STAT.size > len(buf):
        raise ValueError("Truncated STMP LogStat record")
    p50_m, p80_m, count = STMP_STAT.unpack_from(buf, pos)
    pos += STMP_STAT.size
    if count == 0:
        return None, pos
    return LogStats(p50=p50_m / MILLI_SCALE, p80=p80_m / MILLI_SCALE, count=count), pos


# Shrinkage strengths (higher = require more samples before trusting the narrower bucket).
SHRINK_KIND = 10.0
SHRINK_SERVER = 6.0
SHRINK_PROJECT = 4.0
SHRINK_ROLE_KIND = 8.0
SHRINK_ROLE_SERVER = 5.0
SHRINK_ROLE_PROJECT = 3.0
SHRINK_USER_ROLE = 5.0


@dataclass
class LogStats:
    """Compact summary of a log1p(hours) distribution."""

    p50: float
    p80: float
    count: int


@dataclass
class PortableModel:
    """Plain JSON-serializable model artifact ready for a direct Rust port."""

    version: int = 1
    feature_names: list[str] = field(default_factory=lambda: list(FEATURE_NAMES))
    # Linear regression weights on log1p(lag_hours) residual over hierarchical base
    weights: list[float] = field(default_factory=list)
    # Conformal-style residual quantiles (log-space) for P25 / P50 / P80
    residual_q25: float = -0.35
    residual_q50: float = 0.0
    residual_q80: float = 0.35

    # Hierarchical base release-lag stats: log1p(hours)
    global_lag: LogStats = field(default_factory=lambda: LogStats(3.0, 3.7, 0))
    kind_lag: dict[str, LogStats] = field(default_factory=dict)
    server_lag: dict[str, LogStats] = field(default_factory=dict)
    project_lag: dict[str, LogStats] = field(default_factory=dict)

    # Hierarchical per-role step-duration stats: log1p(hours)
    global_role: dict[str, LogStats] = field(default_factory=dict)
    kind_role: dict[str, LogStats] = field(default_factory=dict)     # key: "{kind}|{role}"
    server_role: dict[str, LogStats] = field(default_factory=dict)   # key: "{server_id}|{role}"
    project_role: dict[str, LogStats] = field(default_factory=dict)  # key: "{project_id}|{role}"
    user_role_offset: dict[str, float] = field(default_factory=dict) # key: "{user_id}|{role}"

    def save(self, path: Path) -> None:
        if path.suffix.lower() in (".stmp", ".bin"):
            self.save_packed(path)
            return
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(asdict(self), indent=2) + "\n", encoding="utf-8")

    def save_packed(self, path: Path) -> None:
        """Write a compact little-endian `.stmp` binary file with interned IDs and fixed-point stats."""
        kinds = sorted(
            {
                *self.kind_lag.keys(),
                *(k.split("|", 1)[0] for k in self.kind_role),
            }
        )
        roles = sorted(
            {
                *self.global_role.keys(),
                *(k.split("|", 1)[1] for k in self.kind_role),
                *(k.split("|", 1)[1] for k in self.server_role),
                *(k.split("|", 1)[1] for k in self.project_role),
                *(k.split("|", 1)[1] for k in self.user_role_offset),
            }
        )
        servers = sorted(
            {
                *self.server_lag.keys(),
                *(k.split("|", 1)[0] for k in self.server_role),
            }
        )
        projects = sorted(
            {
                *self.project_lag.keys(),
                *(k.split("|", 1)[0] for k in self.project_role),
            }
        )
        users = sorted({k.split("|", 1)[0] for k in self.user_role_offset})

        out = bytearray()
        out.extend(
            STMP_HEADER.pack(
                STMP_MAGIC,
                STMP_VERSION,
                0,  # flags (reserved)
                len(self.weights),
                len(kinds),
                len(roles),
                0,  # reserved
                len(servers),
                len(projects),
                len(users),
                self.global_lag.count,
            )
        )
        scalars = [
            self.global_lag.p50,
            self.global_lag.p80,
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

        # Dense tables (6 bytes/entry)
        for kind in kinds:
            _pack_stat(out, self.kind_lag.get(kind))
        for srv in servers:
            _pack_stat(out, self.server_lag.get(srv))
        for prj in projects:
            _pack_stat(out, self.project_lag.get(prj))
        for role in roles:
            _pack_stat(out, self.global_role.get(role))

        # Sparse role tables (interned integer keys + 6-byte LogStat)
        out.extend(struct.pack("<I", len(self.kind_role)))
        for key, stat in sorted(self.kind_role.items()):
            k, r = key.split("|", 1)
            out.extend(STMP_KIND_ROLE.pack(kind_idx[k], role_idx[r]))
            _pack_stat(out, stat)

        out.extend(struct.pack("<I", len(self.server_role)))
        for key, stat in sorted(self.server_role.items()):
            s, r = key.split("|", 1)
            out.extend(STMP_OWNER_ROLE.pack(srv_idx[s], role_idx[r]))
            _pack_stat(out, stat)

        out.extend(struct.pack("<I", len(self.project_role)))
        for key, stat in sorted(self.project_role.items()):
            p, r = key.split("|", 1)
            out.extend(STMP_OWNER_ROLE.pack(prj_idx[p], role_idx[r]))
            _pack_stat(out, stat)

        # User-role speed offsets (8 bytes/entry)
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
            server_lag=to_stats_map(raw["server_lag"]),
            project_lag=to_stats_map(raw["project_lag"]),
            global_role=to_stats_map(raw["global_role"]),
            kind_role=to_stats_map(raw["kind_role"]),
            server_role=to_stats_map(raw["server_role"]),
            project_role=to_stats_map(raw["project_role"]),
            user_role_offset=raw["user_role_offset"],
        )

    @classmethod
    def load_packed(cls, path: Path) -> PortableModel:
        """Load a packed `.stmp` binary artifact."""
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

        n_scalars = 5 + n_weights
        scalar_fmt = struct.Struct(f"<{n_scalars}f")
        if pos + scalar_fmt.size > len(buf):
            raise ValueError("Truncated STMP scalars")
        scalars = scalar_fmt.unpack_from(buf, pos)
        pos += scalar_fmt.size
        global_p50, global_p80, q25, q50, q80 = scalars[:5]
        weights = list(scalars[5:])

        kinds, pos = _read_str_table(buf, pos, n_kinds)
        roles, pos = _read_str_table(buf, pos, n_roles)
        servers, pos = _read_str_table(buf, pos, n_servers)
        projects, pos = _read_str_table(buf, pos, n_projects)
        users, pos = _read_str_table(buf, pos, n_users)

        def read_dense(keys: list[str]) -> tuple[dict[str, LogStats], int]:
            nonlocal pos
            table: dict[str, LogStats] = {}
            for key in keys:
                stat, pos = _unpack_stat(buf, pos)
                if stat is not None:
                    table[key] = stat
            return table, pos

        kind_lag, pos = read_dense(kinds)
        server_lag, pos = read_dense(servers)
        project_lag, pos = read_dense(projects)
        global_role, pos = read_dense(roles)

        def read_u32() -> int:
            nonlocal pos
            if pos + 4 > len(buf):
                raise ValueError("Truncated STMP count")
            val = struct.unpack_from("<I", buf, pos)[0]
            pos += 4
            return val

        kind_role: dict[str, LogStats] = {}
        for _ in range(read_u32()):
            k_id, r_id = STMP_KIND_ROLE.unpack_from(buf, pos)
            pos += STMP_KIND_ROLE.size
            stat, pos = _unpack_stat(buf, pos)
            if stat is not None:
                kind_role[f"{kinds[k_id]}|{roles[r_id]}"] = stat

        server_role: dict[str, LogStats] = {}
        for _ in range(read_u32()):
            s_id, r_id = STMP_OWNER_ROLE.unpack_from(buf, pos)
            pos += STMP_OWNER_ROLE.size
            stat, pos = _unpack_stat(buf, pos)
            if stat is not None:
                server_role[f"{servers[s_id]}|{roles[r_id]}"] = stat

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
            global_lag=LogStats(p50=global_p50, p80=global_p80, count=global_count),
            kind_lag=kind_lag,
            server_lag=server_lag,
            project_lag=project_lag,
            global_role=global_role,
            kind_role=kind_role,
            server_role=server_role,
            project_role=project_role,
            user_role_offset=user_role_offset,
        )


def _log_stats(values: np.ndarray) -> LogStats:
    return LogStats(
        p50=float(np.quantile(values, 0.50)),
        p80=float(np.quantile(values, 0.80)),
        count=int(len(values)),
    )


def _shrink(prior: float, stats: LogStats | None, strength: float) -> float:
    if stats is None or stats.count == 0:
        return prior
    weight = stats.count / (stats.count + strength)
    return weight * stats.p50 + (1.0 - weight) * prior


def _shrink_p80(prior: float, stats: LogStats | None, strength: float) -> float:
    if stats is None or stats.count == 0:
        return prior
    weight = stats.count / (stats.count + strength)
    return weight * stats.p80 + (1.0 - weight) * prior


def _base_log_lag(model: PortableModel, project_id: str, server_id: str, kind: str) -> float:
    """Hierarchical baseline estimate in log1p(hours)."""
    est = _shrink(model.global_lag.p50, model.kind_lag.get(kind), SHRINK_KIND)
    est = _shrink(est, model.server_lag.get(server_id), SHRINK_SERVER)
    est = _shrink(est, model.project_lag.get(project_id), SHRINK_PROJECT)
    return est


def _feature_vector(
    *,
    prev_lag_hours: float | None,
    remaining_ratio: float,
    has_delay_reason: bool,
    server_workload: float,
    is_collab: bool,
    is_weekend: bool,
) -> list[float]:
    has_prev = prev_lag_hours is not None and math.isfinite(prev_lag_hours) and prev_lag_hours >= 0.0
    prev_log = math.log1p(prev_lag_hours) if has_prev else 0.0
    return [
        1.0,
        1.0 if has_prev else 0.0,
        prev_log,
        float(np.clip(remaining_ratio, 0.0, 1.0)),
        1.0 if has_delay_reason else 0.0,
        math.log1p(max(server_workload, 0.0)),
        1.0 if is_collab else 0.0,
        1.0 if is_weekend else 0.0,
    ]


def _solve_ridge(x: np.ndarray, y: np.ndarray, l2: float = 2.0) -> list[float]:
    """Closed-form Ridge regression (don't penalize intercept)."""
    d = x.shape[1]
    reg = np.eye(d) * l2
    reg[0, 0] = 0.0
    weights = np.linalg.solve(x.T @ x + reg, x.T @ y)
    return [float(w) for w in weights]


def fit_model(
    releases: pd.DataFrame,
    roles: pd.DataFrame | None = None,
    *,
    l2: float = 2.0,
) -> PortableModel:
    """Fit both hierarchical per-role durations and the linear log-lag release model."""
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
    for srv, grp in clean.groupby("server_id"):
        model.server_lag[str(srv)] = _log_stats(np.log1p(grp["lag_hours"].to_numpy(dtype=float)))
    for prj, grp in clean.groupby("project_id"):
        model.project_lag[str(prj)] = _log_stats(np.log1p(grp["lag_hours"].to_numpy(dtype=float)))

    # Build linear design matrix predicting residual over the hierarchical baseline
    # Use leave-one-out shrinkage on project/server counts to avoid overfitting the baseline
    # when fitting the linear weights.
    x_rows: list[list[float]] = []
    residuals_target = np.empty(len(clean), dtype=float)
    for idx, rec in enumerate(clean.itertuples(index=False)):
        # Use kind-level base during weight fitting so project intercepts don't absorb momentum/workload
        base = _shrink(model.global_lag.p50, model.kind_lag.get(str(rec.project_kind)), SHRINK_KIND)
        residuals_target[idx] = math.log1p(float(rec.lag_hours)) - base

        prev_val = getattr(rec, "prev_lag_1", np.nan)
        prev_lag = float(prev_val) if pd.notna(prev_val) else None
        roles_total = max(int(rec.roles_total), 1)
        roles_done = int(rec.roles_done)
        remaining_ratio = 1.0 - (roles_done / roles_total)
        x_rows.append(
            _feature_vector(
                prev_lag_hours=prev_lag,
                remaining_ratio=remaining_ratio,
                has_delay_reason=bool(rec.has_delay_reason),
                server_workload=float(rec.server_workload),
                is_collab=bool(rec.is_collab),
                is_weekend=int(rec.scheduled_dow) >= 5,
            )
        )

    x_mat = np.asarray(x_rows, dtype=float)
    model.weights = _solve_ridge(x_mat, residuals_target, l2=l2)

    # Calibrate residual quantiles against full hierarchical base + linear adjustment
    full_resid = np.empty(len(clean), dtype=float)
    for idx, rec in enumerate(clean.itertuples(index=False)):
        base = _base_log_lag(model, str(rec.project_id), str(rec.server_id), str(rec.project_kind))
        lin = float(np.dot(model.weights, x_mat[idx]))
        full_resid[idx] = math.log1p(float(rec.lag_hours)) - (base + 0.65 * lin)

    model.residual_q25 = float(np.quantile(full_resid, 0.25))
    model.residual_q50 = float(np.quantile(full_resid, 0.50))
    model.residual_q80 = float(np.quantile(full_resid, 0.80))

    # Stage 2: Per-role duration shrinkage
    if roles is not None and not roles.empty:
        r_clean = roles.loc[(roles["duration_hours"] > 0) & (roles["duration_hours"] <= 24 * 21)].copy()
        if not r_clean.empty:
            for role_key, grp in r_clean.groupby("role"):
                model.global_role[str(role_key)] = _log_stats(np.log1p(grp["duration_hours"].to_numpy(dtype=float)))
            for (kind, role_key), grp in r_clean.groupby(["project_kind", "role"]):
                model.kind_role[f"{kind}|{role_key}"] = _log_stats(np.log1p(grp["duration_hours"].to_numpy(dtype=float)))
            for (srv, role_key), grp in r_clean.groupby(["server_id", "role"]):
                model.server_role[f"{srv}|{role_key}"] = _log_stats(np.log1p(grp["duration_hours"].to_numpy(dtype=float)))
            for (prj, role_key), grp in r_clean.groupby(["project_id", "role"]):
                model.project_role[f"{prj}|{role_key}"] = _log_stats(np.log1p(grp["duration_hours"].to_numpy(dtype=float)))

            # Optional per-assignee speed offset relative to the global role median
            if "user_id" in r_clean.columns:
                assigned = r_clean.dropna(subset=["user_id"])
                for (uid, role_key), grp in assigned.groupby(["user_id", "role"]):
                    g_stats = model.global_role.get(str(role_key))
                    if g_stats is None:
                        continue
                    vals = np.log1p(grp["duration_hours"].to_numpy(dtype=float))
                    w = len(vals) / (len(vals) + SHRINK_USER_ROLE)
                    model.user_role_offset[f"{uid}|{role_key}"] = float(w * (np.median(vals) - g_stats.p50))

    return model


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
    p50 = model.global_lag.p50 - 1.5  # fallback if role was never seen
    p80 = model.global_lag.p80 - 1.3
    source = "fallback"

    g = model.global_role.get(role)
    if g is not None:
        p50, p80, source = g.p50, g.p80, "global"

    k = model.kind_role.get(f"{project_kind}|{role}")
    if k is not None:
        p50 = _shrink(p50, k, SHRINK_ROLE_KIND)
        p80 = _shrink_p80(p80, k, SHRINK_ROLE_KIND)
        if k.count >= 3:
            source = "kind"

    s = model.server_role.get(f"{server_id}|{role}")
    if s is not None:
        p50 = _shrink(p50, s, SHRINK_ROLE_SERVER)
        p80 = _shrink_p80(p80, s, SHRINK_ROLE_SERVER)
        if s.count >= 3:
            source = "server"

    p = model.project_role.get(f"{project_id}|{role}")
    if p is not None:
        p50 = _shrink(p50, p, SHRINK_ROLE_PROJECT)
        p80 = _shrink_p80(p80, p, SHRINK_ROLE_PROJECT)
        if p.count >= 3:
            source = "project"

    if user_id:
        offset = model.user_role_offset.get(f"{user_id}|{role}", 0.0)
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
    remaining_ratio: float = 1.0,
    has_delay_reason: bool = False,
    server_workload: float = 1.0,
    is_collab: bool = False,
    is_weekend: bool = False,
    elapsed_hours: float = 0.0,
    remaining_roles: list[tuple[str, str | None]] | None = None,
) -> tuple[float, float, float]:
    """Predict total lag from `scheduled_at`: `(p25_hours, p50_hours, p80_hours)`.

    When `elapsed_hours > 0` and `remaining_roles` is given, enforces a live floor using
    the sum of the unfinished roles' expected durations so an overdue item never predicts
    a release time in the past.
    """
    base = _base_log_lag(model, project_id, server_id, project_kind)
    feats = _feature_vector(
        prev_lag_hours=prev_lag_hours,
        remaining_ratio=remaining_ratio,
        has_delay_reason=has_delay_reason,
        server_workload=server_workload,
        is_collab=is_collab,
        is_weekend=is_weekend,
    )
    center = base + 0.65 * sum(w * x for w, x in zip(model.weights, feats, strict=True))

    p25 = math.expm1(max(center + model.residual_q25, 0.0))
    p50 = math.expm1(max(center + model.residual_q50, 0.0))
    p80 = math.expm1(max(center + model.residual_q80, 0.0))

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
        # Live ETA floor: cannot release before `elapsed + remaining roles`
        p25 = max(p25, elapsed_hours + rem_50 * 0.65)
        p50 = max(p50, elapsed_hours + rem_50)
        p80 = max(p80, elapsed_hours + rem_80)

    p25 = min(p25, p50)
    p80 = max(p80, p50)
    return p25, p50, p80
