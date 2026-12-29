# showtimes-rs

The backend of [naoTimes](https://naoti.me) Showtimes. It keeps track of what a fansub group is working on: the projects,
who does which role, and how far each episode is.

The [web panel](https://github.com/naoTimesdev/ui) and the naoTimes Discord bot both use the GraphQL API of this server.
You can use it for your own programs too.

- **Projects**: anime, movies, manga, novels, visual novels and games, with their data from AniList, TMDB and VNDB
- **Progress**: the roles of every episode, custom roles, delays, release links and a calendar
- **Groups**: members with their own privileges, and an event log of who changed what
- **Collaborations**: one project shared between groups, with the same progress everywhere
- **RSS**: new posts of a feed, sent to Discord by the bot
- **Accounts**: log in with Discord, an email address or a passkey

## Documentation

| Guide | For |
|---|---|
| [Using naoTimes](https://naoti.me/docs/) (Indonesian) | Groups that use the bot and the panel |
| [API](docs/api.md) | Programs that read or change your projects |
| [Self-hosting](docs/self-hosting.md) | Running your own server |

If you only want to use Showtimes, you do not need to host anything: open [panel.naoti.me](https://panel.naoti.me).

## Docker

```bash
git clone https://github.com/naoTimesdev/showtimes-rs.git
cd showtimes-rs
cp .env.example .env                 # set POSTGRES_PASSWORD
cp config.toml.example config.toml   # replace every placeholder
docker compose up -d
curl http://127.0.0.1:5560/_/health
```

The server does not start while `config.toml` still has the placeholders of the example. The
[self-hosting guide](docs/self-hosting.md) explains each of them.

## Building from source

You need Rust 1.101 or newer, `clang`, `cmake` and Go, and `nasm` on x86-64. To run it you also need PostgreSQL 18 and
Valkey.

```bash
cargo build --locked --release --bin showtimes
./target/release/showtimes   # reads config.toml from the current folder
```

Use `--profile production` instead of `--release` for a smaller and faster binary that takes longer to build.

On macOS and Windows the binary needs the FIPS crypto library next to it. Use `cargo run --release --bin showtimes`, or run
`python3 scripts/copy-aws-fips.py release` after building.

## Contributing

[AGENTS.md](AGENTS.md) has the layout of the code, the commands to run before a commit and the rules. How things work
inside, and why, is in the [working notes](docs/00-README.md).

## License

The server (`showtimes`) and its GraphQL crates (`showtimes_gql/*`) are licensed under the
[AGPL 3.0 only](LICENSE-AGPL), all other crates under the [MPL 2.0](LICENSE-MPL).
