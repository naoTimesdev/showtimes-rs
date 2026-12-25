# showtimes-rs

A big rewrite in progress...

## Requirements

The following project was built with the following requirements in mind:
- Rust `1.101.0` or newer
- PostgreSQL 18
- Redis/Valkey 7.x or newer (Redis (Labs) 7.4+ CE is NOT supported/recommended)
- `nasm` to build on x86-64
- S3-compatible storage (e.g. MinIO, AWS S3, Wasabi, etc.) [`Optional`]

### MSRV

The minimum supported Rust version is `1.101.0`

## Usages
1. Clone the repository
2. Do configuration using `config.toml` file (see `config.toml.example` for reference)
3. Build the binary with `cargo build --locked --release --bin showtimes`
   - Or use the `--profile production` flag for a more optimized build
4. Run the binary with: `./target/release/showtimes`
   - Or in Windows: `.\target\release\showtimes.exe`
   - For production build, use `./target/production/showtimes` (or `.\target\production\showtimes.exe`)
   - On macOS and Windows, use `cargo run` or run `python3 scripts/copy-aws-fips.py release` (or `production`) first: the binary needs the FIPS crypto library next to it
5. Access the API at `http://127.0.0.1:5560` by default

### Docker

1. Copy `.env.example` to `.env`, and set the port, the login of the database and where to keep the data
2. Copy `config.toml.example` to `config.toml`. Its `host`, `port` and `[database]` are not used here
   - The user with the ID 1000 has to be able to read it, the server runs as that one
3. Run `docker compose up -d`. This starts the published image, or run `docker compose build` first to use your own

The databases and images are in `./data`. To move to another machine, run `docker compose down` and copy that folder
with `.env` and `config.toml`. Keep the owners of the files, like with `sudo rsync -a`.

## License

This project has been dual-licensed under the [MPL 2.0](https://github.com/naoTimesdev/showtimes-rs/blob/master/LICENSE-MPL) and [AGPL 3.0 only](https://github.com/naoTimesdev/showtimes-rs/blob/master/LICENSE-AGPL) license. Anyone is free to use and redistribute this project and make sure to link back to the original project. More info: [Mozilla Public License 2.0](https://www.tldrlegal.com/license/mozilla-public-license-2-0-mpl-2) and [GNU Affero General Public License v3](https://www.tldrlegal.com/license/gnu-affero-general-public-license-v3-agpl-3-0)

Please refer to each crates for their respective licenses used since this project is a monorepo.
