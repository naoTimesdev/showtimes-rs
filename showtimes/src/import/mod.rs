//! Bring the data of the old bot over, for the switch to PostgreSQL.
//!
//! This reads files only: a `mongodump`, and the output of `tools/backup_fsrss.py` of the bot. See
//! `docs/05-staging-and-cutover.md`.

use std::path::Path;

use color_eyre::eyre::bail;
use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use showtimes_db::{
    DatabaseShared,
    m::ImageMetadata,
    sqlx::{self, PgConnection},
};
use showtimes_fs::{FsFileKind, FsPool};
use showtimes_rss::manager::RSSManager;
use showtimes_shared::{ulid::Ulid, uuid_to_ulid};

mod bson;
mod covers;
mod legacy;
mod rss;

const USAGE: &str = "Usage:
  showtimes                                           Start the server
  showtimes import-legacy <folder> [options]          Import a mongodump: the folder with showtimesdatas.bson
  showtimes import-legacy <archive> <database> [options]
                                                      The same from a mongodump --archive, which is not compressed
  showtimes import-rss <file> [options]               Import the FansubRSS backup, after import-legacy
  showtimes set-kind <ulid|email|discord-id> <user|admin|owner>
                                                      Change an account's global kind (user, admin, owner)

Options:
  --dry-run  Do everything, then undo it. Nothing is saved and no covers are downloaded
  --reset    Delete what is there first. import-legacy deletes ALL data, import-rss all feeds and premium times";

/// Run the command in the arguments of the program
pub async fn run(
    args: &[String],
    db: &DatabaseShared,
    storage: &FsPool,
    rss: &RSSManager,
) -> color_eyre::Result<()> {
    let (options, args): (Vec<&str>, Vec<&str>) = args
        .iter()
        .map(String::as_str)
        .partition(|arg| arg.starts_with("--"));
    if options
        .iter()
        .any(|option| !["--dry-run", "--reset"].contains(option))
    {
        bail!("Unknown option\n{USAGE}");
    }
    let dry_run = options.contains(&"--dry-run");
    let reset = options.contains(&"--reset");

    let mut notes = Vec::new();
    let result = match args[..] {
        ["import-legacy", path, ref database @ ..] if database.len() <= 1 => {
            let storage = (!dry_run).then_some(storage);
            let dump = legacy::Dump::read(Path::new(path), database.first().copied())?;
            import_legacy(db, storage, &dump, reset, &mut notes).await
        }
        ["import-rss", file] => {
            let rss = (!dry_run).then_some(rss);
            rss::import(db, rss, Path::new(file), reset, &mut notes).await
        }
        _ => bail!("Unknown command\n{USAGE}"),
    };

    // Also after an error, they can explain it
    println!("\nTo look at ({}):", notes.len());
    for note in &notes {
        println!("- {note}");
    }
    let counts = result?;
    println!(
        "\n{:<28}{:>8}{:>10}{:>10}",
        "", "Found", "Left out", "Imported"
    );
    for count in counts {
        println!(
            "{:<28}{:>8}{:>10}{:>10}",
            count.what, count.found, count.skipped, count.imported
        );
    }
    if dry_run {
        println!("\nThis was a dry run, nothing is saved.");
    } else {
        println!("\nDone, the counts match.");
    }
    Ok(())
}

/// Import a dump, without a storage nothing is saved
async fn import_legacy(
    db: &DatabaseShared,
    storage: Option<&FsPool>,
    dump: &legacy::Dump,
    reset: bool,
    notes: &mut Vec<String>,
) -> color_eyre::Result<Vec<Count>> {
    let mut data = legacy::convert(dump, notes)?;

    let mut tx = db.begin().await?;
    if reset {
        // Everything else belongs to a user or a server
        sqlx::query("TRUNCATE users, servers, integrations, collab_syncs, events CASCADE")
            .execute(&mut *tx)
            .await?;
    }
    let is_used: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users) OR EXISTS (SELECT 1 FROM servers)")
            .fetch_one(&mut *tx)
            .await?;
    if is_used {
        bail!("There is data in the database already, use --reset to delete it");
    }

    // After the checks, since this takes the longest
    if let Some(storage) = storage {
        covers::store(storage, &mut data.projects, notes).await?;
    }
    legacy::save(&mut tx, &mut data).await?;
    check_counts(&mut tx, &mut data.counts).await?;
    match storage {
        Some(_) => tx.commit().await?,
        None => tx.rollback().await?,
    }
    Ok(data.counts)
}

/// One line of the summary
#[derive(Debug)]
struct Count {
    what: &'static str,
    /// Where they are saved, everything after `FROM`
    table: &'static str,
    found: usize,
    skipped: usize,
    imported: i64,
}

/// Compare what is saved now with what was found
async fn check_counts(db: &mut PgConnection, counts: &mut [Count]) -> color_eyre::Result<()> {
    for count in counts {
        count.imported = sqlx::QueryBuilder::new("SELECT count(*) FROM ")
            .push(count.table)
            .build_query_scalar()
            .fetch_one(&mut *db)
            .await?;
        if usize::try_from(count.imported)? + count.skipped != count.found {
            bail!(
                "{}: found {}, left out {}, but saved {}. Nothing is imported",
                count.what,
                count.found,
                count.skipped,
                count.imported
            );
        }
    }
    Ok(())
}

/// An ID, which the old data has as text or as a number
#[derive(Debug, Clone)]
struct Id(String);

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Text(String),
            Number(i64),
        }
        Ok(Id(match Value::deserialize(input)? {
            Value::Text(text) => text,
            Value::Number(number) => number.to_string(),
        }))
    }
}

/// For values that can be `null` too
fn or_default<'de, D, T>(input: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(input)?.unwrap_or_default())
}

/// Check for a real ID, it could also be a name or an empty text
fn is_discord_id(id: &str) -> bool {
    // The first 22 bits are not the time, so everything below that is before Discord existed
    id.parse::<u64>().is_ok_and(|id| id >= 1 << 22)
}

/// When something was created on Discord, that is part of the ID
fn discord_time(id: &str) -> Timestamp {
    let id: u64 = id.parse().unwrap_or_default();
    let milliseconds = (id >> 22) + 1_420_070_400_000;
    Timestamp::from_millisecond(milliseconds as i64).unwrap_or_default()
}

/// The same ID every time for the same thing, so that links and covers from one import still work
/// after the next one
fn stable_id(kind: &str, key: &str, time: Timestamp) -> Ulid {
    let hash = aws_lc_rs::digest::digest(
        &aws_lc_rs::digest::SHA256,
        format!("{kind}:{key}").as_bytes(),
    );
    let random = hash.as_ref()[..10].try_into().expect("it has 32 bytes");
    let time = u64::try_from(time.as_millisecond()).unwrap_or_default();
    uuid_to_ulid(uuid::Builder::from_unix_timestamp_millis(time, &random).into_uuid())
}

fn default_image(key: &str) -> ImageMetadata {
    ImageMetadata::new(
        FsFileKind::Invalids.to_name(),
        key,
        "default.png",
        "png",
        None::<String>,
    )
}

#[cfg(test)]
mod tests;
