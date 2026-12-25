//! The feeds of FansubRSS, from the Redis database of the old bot

use std::{collections::BTreeMap, path::Path};

use color_eyre::eyre::{WrapErr, bail};
use jiff::{SignedDuration, Timestamp, ToSpan};
use serde::Deserialize;
use showtimes_db::{
    DatabaseShared,
    m::{
        IntegrationId, IntegrationType, RSSFeed, RSSFeedDisplay, RSSFeedEmbedDisplay, Server,
        ServerPremium,
    },
    page::Page,
    premiums, rss,
    servers::{self, ServerFilter},
    sqlx,
};
use showtimes_rss::{
    manager::RSSManager,
    template::{Template, TemplateToken, parse_template},
};
use showtimes_shared::ulid::Ulid;

use super::{Count, Id, check_counts, discord_time, or_default, stable_id};

/// `ntfsrss_<guild>`
#[derive(Deserialize)]
struct OldServer {
    #[serde(default, deserialize_with = "or_default")]
    feeds: Vec<OldFeed>,
    premium: Option<OldPremiums>,
}

#[derive(Deserialize)]
struct OldFeed {
    id: Id,
    channel: Id,
    #[serde(rename = "feedUrl")]
    url: String,
    message: Option<String>,
    embed: Option<OldEmbed>,
    #[serde(rename = "lastEtag")]
    etag: Option<String>,
    #[serde(rename = "lastModified")]
    last_modified: Option<String>,
}

#[derive(Deserialize)]
struct OldEmbed {
    title: Option<String>,
    description: Option<String>,
    url: Option<String>,
    thumbnail: Option<String>,
    image: Option<String>,
    footer: Option<String>,
    footer_img: Option<String>,
    color: Option<f64>,
    #[serde(default, deserialize_with = "or_default")]
    timestamp: bool,
}

/// This changed over time, the first ones only had yes or no
#[derive(Deserialize)]
#[serde(untagged)]
enum OldPremiums {
    Many(Vec<OldPremium>),
    One(OldPremium),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OldPremium {
    Forever(bool),
    Number(i64),
    Time { start: f64, duration: f64 },
}

/// `ntfsrssd_<guild>_<feed>`
#[derive(Deserialize)]
struct OldFetched {
    #[serde(rename = "fetchedURL")]
    urls: Vec<Option<String>>,
}

/// The names in a template that the server can fill in
const FIELDS: [&str; 15] = [
    "id",
    "title",
    "updated",
    "published",
    "link",
    "links",
    "content",
    "summary",
    "authors",
    "creators",
    "categories",
    "contributors",
    "rights",
    "media_content",
    "media_thumbnail",
];

/// Import the feeds, without a manager nothing is saved
pub async fn import(
    db: &DatabaseShared,
    manager: Option<&RSSManager>,
    file: &Path,
    reset: bool,
    notes: &mut Vec<String>,
) -> color_eyre::Result<Vec<Count>> {
    let content = std::fs::read(file).wrap_err_with(|| format!("{}", file.display()))?;
    let dump: BTreeMap<String, String> = serde_json::from_slice(&content)?;

    let mut tx = db.begin().await?;
    if reset {
        sqlx::query("TRUNCATE rss_feeds, server_premiums CASCADE")
            .execute(&mut *tx)
            .await?;
    }
    let (has_servers, is_used): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM servers),
            EXISTS (SELECT 1 FROM rss_feeds) OR EXISTS (SELECT 1 FROM server_premiums)",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !has_servers {
        bail!("There are no servers, run import-legacy first");
    }
    if is_used {
        bail!("There are feeds or premium times already, use --reset to delete them");
    }

    let now = Timestamp::now();
    let mut feed_count = (0, 0);
    let mut premium_count = (0, 0);
    let mut known_links: Vec<(Ulid, Vec<String>)> = Vec::new();
    for (key, value) in &dump {
        let Some(guild) = key.strip_prefix("ntfsrss_") else {
            if !key.starts_with("ntfsrssd_") {
                bail!("{key} is not from FansubRSS, this is the wrong file");
            }
            continue;
        };
        let old: OldServer = serde_json::from_str(value).wrap_err_with(|| key.clone())?;

        let integration = IntegrationId::new(guild, IntegrationType::DiscordGuild);
        let filter = ServerFilter {
            integration: Some(integration.clone()),
            ..Default::default()
        };
        let found = servers::list(&mut *tx, &filter, &Page::default()).await?;
        let server = match found.into_iter().next() {
            Some(server) => server,
            None => {
                // FansubRSS never needed a Showtimes server
                notes.push(format!(
                    "Server {guild} only has feeds, it is added without an owner"
                ));
                let mut server = Server {
                    id: stable_id("server", guild, discord_time(guild)),
                    avatar: Some(super::default_image("server")),
                    ..Server::new(format!("Server {guild}"), Vec::new())
                        .with_integration(integration)
                };
                servers::save(&mut tx, &mut server).await?;
                server
            }
        };

        for (index, old) in old.feeds.into_iter().enumerate() {
            feed_count.0 += 1;
            let name = format!("{}: feed {}", server.name, old.url);
            let Ok(url) = old.url.parse() else {
                feed_count.1 += 1;
                notes.push(format!("{name} is left out, that is not an address"));
                continue;
            };
            let fetched = dump.get(&format!("ntfsrssd_{guild}_{}", old.id.0));
            // The oldest ones are used when there are too many, so keep the order
            let offset = i64::try_from(index)?.milliseconds();
            let mut feed = RSSFeed {
                id: stable_id(
                    "feed",
                    &format!("{guild}/{}", old.id.0),
                    discord_time(guild) + offset,
                ),
                integrations: vec![IntegrationId::new(
                    old.channel.0,
                    IntegrationType::DiscordChannel,
                )],
                display: RSSFeedDisplay {
                    // Without a message the old bot only sent the embed, `None` is the default one
                    message: match old.message.filter(|text| !text.is_empty()) {
                        Some(text) => convert_template(&text, &name, notes),
                        None => Some(String::new()),
                    },
                    embed: old
                        .embed
                        .and_then(|embed| convert_embed(embed, &name, notes)),
                },
                // Without the old posts the next fetch must get the whole feed, to remember them
                last_mod: old
                    .last_modified
                    .filter(|value| fetched.is_some() && !value.is_empty()),
                etag: old
                    .etag
                    .filter(|value| fetched.is_some() && !value.is_empty()),
                created: now + offset,
                ..RSSFeed::new(url, server.id)
            };
            rss::save(&mut *tx, &mut feed).await?;

            match fetched {
                Some(value) => {
                    let old: OldFetched =
                        serde_json::from_str(value).wrap_err_with(|| name.clone())?;
                    known_links.push((feed.id, old.urls.into_iter().flatten().collect()));
                }
                None => notes.push(format!(
                    "{name} has no list of old posts, so the posts that are in it at the first fetch \
                     are not sent"
                )),
            }
        }

        let premium = match old.premium {
            Some(OldPremiums::Many(many)) => many,
            Some(OldPremiums::One(one)) => vec![one],
            None => Vec::new(),
        };
        for old in premium {
            let Some(ends_at) = premium_end(old)? else {
                continue;
            };
            premium_count.0 += 1;
            if ends_at <= now {
                premium_count.1 += 1;
                continue;
            }
            premiums::save(&mut *tx, &mut ServerPremium::new(server.id, ends_at)).await?;
        }
    }

    let count = |what, table, (found, skipped)| Count {
        what,
        table,
        found,
        skipped,
        imported: 0,
    };
    let mut counts = vec![
        count("Feeds", "rss_feeds", feed_count),
        // The ones that are over are left out
        count("Premium times", "server_premiums", premium_count),
    ];
    check_counts(&mut tx, &mut counts).await?;

    let Some(manager) = manager else {
        tx.rollback().await?;
        return Ok(counts);
    };
    // Before the commit: without these the server would send old posts again
    for (feed, links) in known_links {
        manager.flush_entries(feed).await?;
        manager.push_keys(feed, links).await?;
    }
    tx.commit().await?;
    Ok(counts)
}

/// When a premium time ends, `None` if there never was one
fn premium_end(old: OldPremium) -> color_eyre::Result<Option<Timestamp>> {
    Ok(match old {
        OldPremium::Forever(false) | OldPremium::Number(0) => None,
        OldPremium::Forever(true) | OldPremium::Number(_) => Some(Timestamp::MAX),
        // Negative means forever here
        OldPremium::Time { start, duration } if start < 0.0 || duration < 0.0 => {
            Some(Timestamp::MAX)
        }
        OldPremium::Time { start, duration } => {
            let start = Timestamp::from_second(start as i64)?;
            let end = start.checked_add(SignedDuration::from_secs(duration as i64));
            Some(end.unwrap_or(Timestamp::MAX))
        }
    })
}

/// The old bot only sent embeds that have a title and a description
fn convert_embed(
    old: OldEmbed,
    name: &str,
    notes: &mut Vec<String>,
) -> Option<RSSFeedEmbedDisplay> {
    let mut convert = |text: Option<String>| convert_template(&text?, name, notes);
    let (title, description) = (convert(old.title), convert(old.description));
    if title.is_none() || description.is_none() {
        return None;
    }
    Some(RSSFeedEmbedDisplay {
        title,
        description,
        url: convert(old.url),
        thumbnail: convert(old.thumbnail),
        image: convert(old.image),
        footer: convert(old.footer),
        footer_image: convert(old.footer_img),
        // There was no author, `None` is the default one
        author: Some(String::new()),
        author_image: Some(String::new()),
        color: Some(old.color.map_or(0x525252, |color| color as u32)),
        timestamped: old.timestamp,
    })
}

/// Rename the fields that are called something else now
fn convert_template(text: &str, name: &str, notes: &mut Vec<String>) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let text = text
        .replace("\\n", "\n")
        .replace("{author}", "{authors}")
        .replace("{tags}", "{categories}")
        .replace("{description}", "{summary}");
    for token in parse_template(&text).ok()? {
        if let TemplateToken::Template(Template::Named(field)) = token
            && !FIELDS.contains(&field)
        {
            notes.push(format!("{name}: there is no {{{field}}} anymore"));
        }
    }
    Some(text)
}
