# 10 - Release-time predictor

`showtimes-predictor` trains and evaluates compact `STMP` v3 binary models in pure Rust (zero external ML dependencies)
and hot-reloads them inside `showtimes` without restarting the server.

## Server configuration

Add `[predictor]` to `config.toml`:

```toml
[predictor]
model_path = "/var/lib/showtimes/model.stmp"
watch_interval = 30 # seconds
```

- Missing file at startup is fine: the server logs a warning and waits for it to appear.
- When the trainer atomically replaces the file, the server reloads it on the next poll (keeps the previous good model
  on any parse error).
- Admins can check the active model via GraphQL:

```graphql
query {
  predictorInfo {
    loaded
    sampleCount
    projectCount
  }
}
```

## Build the trainer CLI

```bash
cargo build --release -p showtimes-predictor --features cli
```

Use a **read-only PostgreSQL role** for `DATABASE_URL` (`showtimes-predictor` runs inside `SET TRANSACTION READ ONLY`
and writes the output file atomically via `*.stmp.tmp` + rename).

## Systemd timer (recommended on Linux)

`/etc/systemd/system/showtimes-predictor.service`:

```ini
[Unit]
Description=Retrain showtimes release-time predictor model
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
Type=oneshot
User=showtimes
EnvironmentFile=/etc/showtimes/predictor.env
ExecStart=/usr/local/bin/showtimes-predictor --out /var/lib/showtimes/model.stmp
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/showtimes
```

`/etc/systemd/system/showtimes-predictor.timer`:

```ini
[Unit]
Description=Run showtimes-predictor daily

[Timer]
OnCalendar=*-*-* 03:30:00
RandomizedDelaySec=10m
Persistent=true

[Install]
WantedBy=timers.target
```

Enable it:

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now showtimes-predictor.timer
```

## Docker Compose / cron alternative

Mount the same directory containing `model.stmp` into both `showtimes` (read-only) and a lightweight cron container
(read-write):

```yaml
services:
  showtimes:
    volumes:
      - ./data/predictor:/data/predictor:ro

  predictor-cron:
    image: ghcr.io/naotimesdev/showtimes-predictor:latest
    environment:
      DATABASE_URL: "postgres://readonly_user:pass@postgres:5432/showtimes"
    volumes:
      - ./data/predictor:/data/predictor
    entrypoint:
      - /bin/sh
      - -c
      - |
        while true; do
          showtimes-predictor --out /data/predictor/model.stmp || true
          sleep 86400
        done
```
