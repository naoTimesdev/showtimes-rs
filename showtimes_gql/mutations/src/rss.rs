use std::sync::Arc;

use async_graphql::{InputObject, dataloader::DataLoader};
use showtimes_db::{
    DatabaseShared,
    m::{RSSFeed, RSSFeedDisplay, User, UserPrivilege},
    premiums, rss, servers,
    sqlx::PgConnection,
};
use showtimes_events::m::{EventKind, FeedEvent};
use showtimes_gql_common::{
    DbErrorExt, GQLErrorCode, OkResponse, UlidGQL, data_loader::RSSFeedLoader, errors::GQLError,
};
use showtimes_gql_events_models::rss::{RSSFeedRenderedGQL, render_feed_display_with_entry};
use showtimes_gql_models::rss::RSSFeedGQL;
use showtimes_rss::FeedEntryCloned;
use showtimes_shared::ulid::Ulid;

use crate::{
    IntegrationActionGQL, IntegrationInputGQL, IntegrationValidator, begin, events_by,
    is_string_set, is_vec_set, server_with_privilege, update_integrations,
};

/// The RSS feed input object for creating a new RSS feed
#[derive(InputObject)]
#[graphql(name = "RSSFeedCreateInputGQL")]
pub struct RSSFeedCreateInputGQL {
    /// The RSS URL
    url: String,
    /// The attached server
    server: UlidGQL,
    /// The list of integration to add, update, or remove
    #[graphql(validator(
        custom = "IntegrationValidator::with_limit(vec![IntegrationActionGQL::Add])"
    ))]
    integrations: Option<Vec<IntegrationInputGQL>>,
}

/// The RSS display embed feed input object for updating an existing RSS feed
#[derive(InputObject)]
#[graphql(name = "RSSFeedEmbedDisplayUpdateInputGQL")]
pub struct RSSFeedEmbedDisplayUpdateInputGQL {
    /// The title of the RSS feed.
    title: Option<String>,
    /// The description of the RSS feed.
    description: Option<String>,
    /// The URL of the RSS feed.
    url: Option<String>,
    /// The thumbnail URL of the RSS feed.
    thumbnail: Option<String>,
    /// The image URL of the RSS feed.
    image: Option<String>,
    /// The footer of the RSS feed.
    footer: Option<String>,
    /// The footer image icon URL of the RSS feed.
    #[graphql(name = "footerImage")]
    footer_image: Option<String>,
    /// The author of the RSS feed.
    author: Option<String>,
    /// The author icon URL of the RSS feed.
    #[graphql(name = "authorImage")]
    author_image: Option<String>,
    /// The color of the RSS feed.
    color: Option<u32>,
    /// A boolean indicating whether the RSS feed is timestamped or not.
    timestamped: Option<bool>,
}

impl RSSFeedEmbedDisplayUpdateInputGQL {
    /// Check if any field is set
    fn is_any_set(&self) -> bool {
        is_string_set(&self.title)
            || is_string_set(&self.description)
            || is_string_set(&self.url)
            || is_string_set(&self.thumbnail)
            || is_string_set(&self.image)
            || is_string_set(&self.footer)
            || is_string_set(&self.footer_image)
            || is_string_set(&self.author)
            || is_string_set(&self.author_image)
            || self.color.is_some()
            || self.timestamped.is_some()
    }

    fn as_display(
        &self,
        original: &Option<showtimes_db::m::RSSFeedEmbedDisplay>,
    ) -> showtimes_db::m::RSSFeedEmbedDisplay {
        let timestamped = if let Some(embed) = original {
            self.timestamped.unwrap_or(embed.timestamped)
        } else {
            self.timestamped.unwrap_or(true)
        };

        let author = if let Some(author) = &self.author {
            Some(author.clone())
        } else if let Some(embed) = original {
            embed.author.clone()
        } else {
            None
        };

        let author_image = if let Some(author_image) = &self.author_image {
            Some(author_image.clone())
        } else if let Some(embed) = original {
            embed.author_image.clone()
        } else {
            None
        };

        showtimes_db::m::RSSFeedEmbedDisplay {
            title: self.title.clone(),
            description: self.description.clone(),
            url: self.url.clone(),
            thumbnail: self.thumbnail.clone(),
            image: self.image.clone(),
            footer: self.footer.clone(),
            footer_image: self.footer_image.clone(),
            author,
            author_image,
            color: self.color,
            timestamped,
        }
    }
}

/// The RSS display feed input object for updating an existing RSS feed
#[derive(InputObject)]
#[graphql(name = "RSSFeedDisplayUpdateInputGQL")]
pub struct RSSFeedDisplayUpdateInputGQL {
    /// The message that will be send, maximum of 1500 characters
    ///
    /// This part cannot be removed entirely, if you don't want message leave it empty!
    #[graphql(validator(chars_max_length = 1500))]
    message: Option<String>,
    /// The embed display information of the RSS feed
    ///
    /// To remove the embed display information you should use `unsetEmbed` field.
    embed: Option<RSSFeedEmbedDisplayUpdateInputGQL>,
    /// Unset the embed display information of the RSS feed.
    ///
    /// This takes precedence over the `embed` field
    #[graphql(name = "unsetEmbed")]
    unset_embed: Option<bool>,
}

/// The RSS display feed input object for previewing an existing RSS feed
#[derive(InputObject)]
#[graphql(name = "RSSFeedDisplayPreviewInputGQL")]
pub struct RSSFeedDisplayPreviewInputGQL {
    /// The message that will be send, maximum of 1500 characters
    ///
    /// This part cannot be removed entirely, if you don't want message leave it empty!
    #[graphql(validator(chars_max_length = 1500))]
    message: Option<String>,
    /// The embed display information of the RSS feed
    embed: Option<RSSFeedEmbedDisplayUpdateInputGQL>,
}

impl RSSFeedDisplayUpdateInputGQL {
    /// Check if any field is set
    fn is_any_set(&self) -> bool {
        let is_embed_set = self.embed.as_ref().is_some_and(|d| d.is_any_set());
        // An empty message removes it
        self.message.is_some() || self.unset_embed.is_some() || is_embed_set
    }
}

/// The RSS feed input object for updating an existing RSS feed
#[derive(InputObject)]
#[graphql(name = "RSSFeedUpdateInputGQL")]
pub struct RSSFeedUpdateInputGQL {
    /// The RSS URL
    url: Option<String>,
    /// The list of integration to add, update, or remove
    #[graphql(validator(custom = "IntegrationValidator::new()"))]
    integrations: Option<Vec<IntegrationInputGQL>>,
    /// The display information of the RSS feed
    display: Option<RSSFeedDisplayUpdateInputGQL>,
    /// Enable or disable the RSS feed
    enable: Option<bool>,
}

impl RSSFeedUpdateInputGQL {
    /// Check if any field is set
    fn is_any_set(&self) -> bool {
        is_string_set(&self.url)
            || is_vec_set(&self.integrations)
            || self.display.as_ref().is_some_and(|d| d.is_any_set())
            || self.enable.is_some()
    }
}

/// How many feeds a server can enable
struct FeedLimit {
    limit: usize,
    has_premium: bool,
}

/// Get the feeds of a server and how many of them can be enabled.
///
/// This locks the server, so that two requests at once cannot both use the last free place.
async fn feeds_and_limit(
    ctx: &async_graphql::Context<'_>,
    tx: &mut PgConnection,
    server: Ulid,
) -> async_graphql::Result<(Vec<RSSFeed>, FeedLimit)> {
    servers::find_for_update(tx, &[server])
        .await
        .db_error(GQLErrorCode::ServerRequestFails)?;
    let has_premium = premiums::find_by_servers(&mut *tx, &[server])
        .await
        .db_error(GQLErrorCode::ServerPremiumRequestFails)?
        .iter()
        .any(|p| p.ends_at >= jiff::Timestamp::now());
    let feeds = rss::find_by_servers(tx, &[server])
        .await
        .db_error(GQLErrorCode::RSSFeedRequestFails)?;

    let config = ctx.data_unchecked::<Arc<showtimes_shared::Config>>();
    let limit = if has_premium {
        config.rss.premium_limit.unwrap_or(5)
    } else {
        config.rss.standard_limit.unwrap_or(2)
    };
    let limit = FeedLimit {
        limit: limit as usize,
        has_premium,
    };
    Ok((feeds, limit))
}

fn parse_url(url: &str) -> async_graphql::Result<url::Url> {
    url::Url::parse(url).map_err(|err| {
        GQLError::new(err.to_string(), GQLErrorCode::RSSFeedInvalidURL)
            .extend(|e| e.set("url", url))
            .build()
    })
}

fn feed_not_found(id: Ulid) -> GQLError {
    GQLError::new("RSS Feed not found", GQLErrorCode::RSSFeedNotFound)
        .extend(|e| e.set("id", id.to_string()))
}

/// Get a feed, but only if the user may manage the feeds of that server
async fn load_feed(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: Ulid,
) -> async_graphql::Result<RSSFeed> {
    let loader = ctx.data_unchecked::<DataLoader<RSSFeedLoader>>();
    let feed = loader
        .load_one(id)
        .await?
        .ok_or_else(|| feed_not_found(id))?;
    server_with_privilege(ctx, user, feed.creator, UserPrivilege::Admin).await?;
    Ok(feed)
}

async fn validate_rss_feed(url: &str, server_id: Ulid) -> Result<(), GQLError> {
    // Check if feed is Valid
    let feed_valid = showtimes_rss::test_feed_validity(url).await.map_err(|e| {
        GQLError::new(e.to_string(), GQLErrorCode::RSSFeedFetchError).extend(|f| {
            f.set("url", url);
            f.set("server", server_id.to_string());
            match e {
                showtimes_rss::RSSError::Feed(_) => {
                    f.set("kind", "feed_parse");
                }
                showtimes_rss::RSSError::InvalidUrl(_) => {
                    f.set("kind", "invalid_url");
                }
                showtimes_rss::RSSError::Reqwest(_) => {
                    f.set("kind", "http_request");
                }
                showtimes_rss::RSSError::PrivateAddress => {
                    f.set("kind", "private_address");
                }
            }
        })
    })?;

    if !feed_valid {
        Err(
            GQLError::new("RSS feed is invalid", GQLErrorCode::RSSFeedInvalidFeed).extend(|f| {
                f.set("url", url);
                f.set("server", server_id.to_string());
            }),
        )
    } else {
        Ok(())
    }
}

pub async fn mutate_rss_feed_create(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    input: RSSFeedCreateInputGQL,
) -> async_graphql::Result<RSSFeedGQL> {
    let server = *input.server;
    server_with_privilege(ctx, user, server, UserPrivilege::Admin).await?;

    let url = parse_url(&input.url)?;
    validate_rss_feed(&input.url, server).await?;

    let mut tx = begin(ctx).await?;
    let (feeds, limit) = feeds_and_limit(ctx, &mut tx, server).await?;
    if feeds.iter().any(|feed| feed.url == url) {
        return GQLError::new(
            "RSS feed already exists",
            GQLErrorCode::RSSFeedAlreadyExists,
        )
        .extend(|e| {
            e.set("url", &input.url);
            e.set("server", server.to_string());
        })
        .into();
    }

    let mut feed = RSSFeed::new(url, server);
    update_integrations(
        user,
        &mut feed.integrations,
        input.integrations.as_deref().unwrap_or_default(),
    )?;
    feed.enabled = feeds.iter().filter(|f| f.enabled).count() < limit.limit;

    rss::save(&mut tx, &mut feed)
        .await
        .db_error(GQLErrorCode::RSSFeedCreateError)?;
    let mut events = events_by(ctx, user);
    let event = FeedEvent::new(&feed);
    events.push_in(server, None, EventKind::FeedCreated, event);
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::RSSFeedCreateError)?;

    Ok(RSSFeedGQL::from(&feed))
}

pub async fn mutate_rss_feed_update(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    input: RSSFeedUpdateInputGQL,
) -> async_graphql::Result<RSSFeedGQL> {
    if !input.is_any_set() {
        return GQLError::new("No fields to update", GQLErrorCode::MissingModification).into();
    }

    let server = load_feed(ctx, user, *id).await?.creator;
    let new_url = match &input.url {
        Some(url) => {
            let parsed = parse_url(url)?;
            validate_rss_feed(url, server).await?;
            Some(parsed)
        }
        None => None,
    };

    let mut tx = begin(ctx).await?;
    let (mut feeds, limit) = feeds_and_limit(ctx, &mut tx, server).await?;
    let index = feeds
        .iter()
        .position(|feed| feed.id == *id)
        .ok_or_else(|| feed_not_found(*id))?;
    let mut feed = feeds.swap_remove(index);
    let old = feed.clone();

    if let Some(enable) = input.enable {
        // `feeds` only has the other feeds left
        let enabled = feeds.iter().filter(|f| f.enabled).count();
        if enable && !feed.enabled && enabled >= limit.limit {
            return GQLError::new(
                "Unable to enable more RSS feeds",
                GQLErrorCode::RSSFeedLimitReached,
            )
            .extend(|e| {
                e.set("id", id.to_string());
                e.set("server", server.to_string());
                e.set("rss_count", enabled);
                e.set("has_premium", limit.has_premium);
                e.set("limit", limit.limit);
            })
            .into();
        }
        feed.enabled = enable;
        feed.failures = 0;
    }

    if let Some(url) = new_url {
        // It was given up after too many failures, and this address was just fetched
        if !feed.enabled && feed.failures > 0 {
            feed.enabled = feeds.iter().filter(|f| f.enabled).count() < limit.limit;
        }
        feed.failures = 0;
        if url != feed.url {
            feed.url = url;
            // These belong to the old address
            feed.last_mod = None;
            feed.etag = None;
        }
    }

    if let Some(display) = &input.display {
        if display.unset_embed == Some(true) {
            feed.display.embed = None;
        } else if let Some(embed) = &display.embed {
            feed.display.embed = Some(embed.as_display(&feed.display.embed));
        }

        if let Some(message) = &display.message {
            feed.display.message = Some(message.clone());
        }
    }

    update_integrations(
        user,
        &mut feed.integrations,
        input.integrations.as_deref().unwrap_or_default(),
    )?;

    rss::save(&mut tx, &mut feed)
        .await
        .db_error(GQLErrorCode::RSSFeedUpdateError)?;
    let mut events = events_by(ctx, user);
    if let Some(event) = FeedEvent::changed(&old, &feed) {
        events.push_in(server, None, EventKind::FeedUpdated, event);
    }
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::RSSFeedUpdateError)?;

    Ok(RSSFeedGQL::from(&feed))
}

pub async fn mutate_rss_feed_delete(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
) -> async_graphql::Result<OkResponse> {
    let feed = load_feed(ctx, user, *id).await?;
    let mut tx = crate::begin(ctx).await?;
    rss::delete(&mut tx, feed.id)
        .await
        .db_error(GQLErrorCode::RSSFeedDeleteError)?;
    let mut events = events_by(ctx, user);
    let event = FeedEvent::new(&feed);
    events.push_in(feed.creator, None, EventKind::FeedDeleted, event);
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::RSSFeedDeleteError)?;

    Ok(OkResponse::ok("RSS feed deleted"))
}

pub async fn mutate_rss_feed_preview(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    input: Option<RSSFeedDisplayPreviewInputGQL>,
) -> async_graphql::Result<Option<RSSFeedRenderedGQL>> {
    let feed = load_feed(ctx, user, *id).await?;

    let latest = showtimes_events::find_latest_rss(ctx.data_unchecked::<DatabaseShared>(), feed.id)
        .await
        .db_error(GQLErrorCode::RSSFeedLatestRequestFails)?;
    let entry = match latest {
        Some(latest) => latest.entry().clone(),
        None => match fetch_first_entry(feed.url.as_str()).await? {
            Some(entry) => entry,
            None => return Ok(None),
        },
    };

    let display = match input {
        None => feed.display,
        Some(RSSFeedDisplayPreviewInputGQL { message, embed }) => {
            let message = message.unwrap_or_default();
            match embed {
                Some(embed) => {
                    let embed = embed.as_display(&feed.display.embed);
                    RSSFeedDisplay::new_with_embed(&message, embed)
                }
                None => RSSFeedDisplay::new(&message),
            }
        }
    };

    render_feed_display_with_entry(&display, entry).map(Some)
}

/// What the newest post of an address would look like, before it is added
pub async fn mutate_rss_url_preview(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    server: UlidGQL,
    url: String,
) -> async_graphql::Result<Option<RSSFeedRenderedGQL>> {
    server_with_privilege(ctx, user, *server, UserPrivilege::Admin).await?;
    parse_url(&url)?;

    match fetch_first_entry(&url).await? {
        Some(entry) => render_feed_display_with_entry(&RSSFeedDisplay::default(), entry).map(Some),
        None => Ok(None),
    }
}

/// The newest post of a feed that the server has not seen anything of yet
async fn fetch_first_entry(url: &str) -> Result<Option<FeedEntryCloned>, GQLError> {
    let parsed = showtimes_rss::parse_feed(url, None).await.map_err(|err| {
        let code = match err {
            showtimes_rss::RSSError::Feed(_) => GQLErrorCode::RSSFeedInvalidFeed,
            _ => GQLErrorCode::RSSFeedFetchError,
        };
        GQLError::new(err.to_string(), code).extend(|e| e.set("url", url))
    })?;
    let entry = parsed.and_then(|parsed| parsed.entries.into_iter().next());
    Ok(entry.map(|entry| {
        let fields = entry.into_iter();
        fields
            .map(|(key, value)| (key.to_string(), value))
            .collect()
    }))
}
