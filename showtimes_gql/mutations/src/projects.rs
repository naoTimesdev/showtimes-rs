use std::sync::{Arc, LazyLock};

use async_graphql::{
    CustomValidator, Enum, InputObject, MaybeUndefined, Upload, dataloader::DataLoader,
};
use jiff::ToSpan;
use showtimes_db::{
    collabs,
    m::{
        ImageMetadata, IntegrationId, IntegrationType, Project, ProjectProgress, ProjectStatus,
        User, UserKind, UserPrivilege,
    },
    projects,
    sqlx::PgConnection,
};
use showtimes_derive::EnumName;
use showtimes_events::{
    Events,
    m::{
        CollabRetractedEvent, EventKind, ProjectChange, ProjectChangedEvent, ProjectCreatedEvent,
        ProjectDeletedEvent,
    },
};
use showtimes_fs::{FsFileKind, FsPool};
use showtimes_gql_common::{
    DateTimeGQL, DbErrorExt, GQLErrorCode, GQLErrorExt, OkResponse, UlidGQL,
    data_loader::{ProjectDataLoader, UserDataLoader},
    errors::GQLError,
    image::detect_format,
};
use showtimes_gql_models::{
    projects::{ProjectGQL, ProjectStatusGQL},
    search::ExternalSearchSource,
};
use showtimes_metadata::m::AnilistMediaFormat;
use showtimes_session::oauth2::discord::DiscordClient;
use showtimes_shared::{ulid::Ulid, ulid_serializer};

use crate::{
    IntegrationInputGQL, IntegrationValidator, ValidateLink, begin, events_by, is_string_set,
    is_vec_set, push_collab_left, server_with_privilege, store_image, store_image_content,
    update_integrations,
};

static JST_TZ: LazyLock<jiff::tz::TimeZone> =
    LazyLock::new(|| jiff::tz::TimeZone::get("Asia/Tokyo").unwrap());

/// The input information of an external metadata source
#[derive(InputObject)]
#[graphql(name = "ProjectCreateMetadataInputGQL")]
pub struct ProjectCreateMetadataInputGQL {
    /// The ID of the external metadata source
    id: String,
    /// The kind of the external metadata source
    kind: ExternalSearchSource,
    /// Override total item count (episodes, chapters, volumes, etc.)
    ///
    /// Without it, there are as many as the source says. The rest of a series comes out weekly, and of anything else it
    /// has no date
    #[graphql(name = "totalCount", validator(minimum = 1, maximum = 2000))]
    total_count: Option<i32>,
    /// Override start date of the series or project
    ///
    /// If the source knows when everything comes out, then only the day matters: all of it moves with the first one
    #[graphql(name = "startDate")]
    start_date: Option<DateTimeGQL>,
}

struct ValidateRole;

impl CustomValidator<String> for ValidateRole {
    fn check(&self, value: &String) -> Result<(), async_graphql::InputValueError<String>> {
        if value.is_empty() {
            return Err(async_graphql::InputValueError::custom(format!(
                "Role `{}` key cannot be empty",
                value
            )));
        };

        if !value.is_ascii() {
            return Err(async_graphql::InputValueError::custom(format!(
                "Role `{}` key must be ASCII",
                value
            )));
        }

        if value.contains(' ') {
            return Err(async_graphql::InputValueError::custom(format!(
                "Role `{}` key cannot contain spaces",
                value
            )));
        }

        if &value.to_ascii_uppercase() != value {
            return Err(async_graphql::InputValueError::custom(format!(
                "Role `{}` key must be uppercase",
                value
            )));
        }

        Ok(())
    }
}

/// A custom localized name for a project role
#[derive(InputObject)]
#[graphql(name = "RoleTranslationInputGQL")]
pub struct RoleTranslationInputGQL {
    /// Locale tag (e.g. `"id"`, `"en"`, `"ja-JP"`)
    #[graphql(validator(min_length = 1, chars_max_length = 32))]
    locale: String,
    /// Localized role name
    #[graphql(validator(min_length = 1, chars_max_length = 128))]
    name: String,
}

fn collect_role_translations(
    translations: &[RoleTranslationInputGQL],
) -> std::collections::BTreeMap<String, String> {
    translations
        .iter()
        .filter_map(|item| {
            let locale = item.locale.trim();
            let name = item.name.trim();
            (!locale.is_empty() && !name.is_empty()).then(|| (locale.to_string(), name.to_string()))
        })
        .collect()
}

/// The input for roles information
#[derive(InputObject)]
#[graphql(name = "ProjectRoleInputGQL")]
pub struct ProjectRoleInputGQL {
    /// The role key
    #[graphql(validator(custom = "ValidateRole"))]
    key: String,
    /// The role default long name
    #[graphql(validator(min_length = 1))]
    name: String,
    /// Optional display order (defaults to the position in the list on create, or appended on add)
    order: Option<i32>,
    /// Optional custom translations for this role (empty list clears them on update)
    translations: Option<Vec<RoleTranslationInputGQL>>,
}

/// The action for updating a role
#[derive(Enum, Debug, Copy, Clone, Eq, PartialEq, PartialOrd, Ord, EnumName)]
#[graphql(rename_items = "SCREAMING_SNAKE_CASE")]
#[enum_name(rename_items = "SCREAMING_SNAKE_CASE")]
pub enum ProjectRoleUpdateAction {
    /// Add new role
    Add,
    /// Remove a role
    Remove,
    /// Update a role
    Update,
}

/// The update information for a role
#[derive(InputObject)]
#[graphql(name = "ProjectRoleUpdateInputGQL")]
pub struct ProjectRoleUpdateInputGQL {
    /// The role itself
    role: ProjectRoleInputGQL,
    /// The action to perform for this role
    action: ProjectRoleUpdateAction,
}

/// The input assignees for a project
#[derive(InputObject)]
#[graphql(name = "ProjectAssigneeInputGQL")]
pub struct ProjectAssigneeInputGQL {
    /// The user ID
    id: UlidGQL,
    /// The role key
    #[graphql(validator(custom = "ValidateRole"))]
    role: String,
}

/// The update information for a assignee for a project
#[derive(InputObject)]
#[graphql(name = "ProjectAssigneeUpdateInputGQL")]
pub struct ProjectAssigneeUpdateInputGQL {
    /// The person itself
    ///
    /// To remove a person from a role, just set this to `None` or `null`
    id: Option<UlidGQL>,
    /// The role key
    #[graphql(validator(custom = "ValidateRole"))]
    role: String,
}

/// The update information of a status on each role of a progress
#[derive(InputObject)]
#[graphql(name = "ProjectProgressStatusUpdateInputGQL")]
pub struct ProjectProgressStatusUpdateInputGQL {
    /// The role key
    #[graphql(validator(custom = "ValidateRole"))]
    role: String,
    /// The status of the role
    finished: Option<bool>,
    /// Someone else who does it only in this item, `null` for who has the role in the project
    ///
    /// Only those who manage the project can change it
    substitute: MaybeUndefined<UlidGQL>,
}

/// The update information for a progress in the project
///
/// All fields optional except `number`, provide if you
/// want to update it.
///
/// This is only used in `projectUpdate` mutation; to add or remove items manually,
/// use `updateProjectProgressAdd` / `updateProjectProgressRemove`.
#[derive(InputObject)]
#[graphql(name = "ProjectProgressUpdateInputGQL")]
pub struct ProjectProgressUpdateInputGQL {
    /// The progress item number
    number: u64,
    /// Is the item finished or not
    finished: Option<bool>,
    /// The scheduled release/airing date of the item.
    #[graphql(name = "scheduledAt")]
    scheduled_at: Option<DateTimeGQL>,
    /// Remove the date, when set to `true` this will take precedence over `scheduledAt`
    #[graphql(name = "unsetSchedule")]
    unset_schedule: Option<bool>,
    /// Let `syncMetadata` change the date again, also when it is in the same update
    ///
    /// Nothing changes if that update shows that the source has no date for it
    #[graphql(name = "followSource")]
    follow_source: Option<bool>,
    /// Delay reason, set `unsetDelay` to `true` to remove
    #[graphql(name = "delayReason", validator(min_length = 1))]
    delay_reason: Option<String>,
    /// Unset the delay reason, when set to `true` this will take
    /// precedence over `delayReason`
    #[graphql(name = "unsetDelay")]
    unset_delay: Option<bool>,
    /// Another name for the item, an empty one goes back to only the number
    #[graphql(validator(chars_max_length = 128))]
    title: Option<String>,
    /// Where the release can be found, an empty one removes it
    ///
    /// Only released items have one: it is ignored for others, and undoing a release removes it
    #[graphql(name = "releaseUrl", validator(custom = "ValidateLink"))]
    release_url: Option<String>,
    /// The status of each role in the item
    ///
    /// This will only update the status for the role that is provided
    /// in the list, to not update the status, just do not include the list
    statuses: Option<Vec<ProjectProgressStatusUpdateInputGQL>>,
    /// Do a silent update, this will not broadcast the event for status change.
    ///
    /// This will be overridden when it's updating other synchronized project and
    /// that project status is currently set to `ARCHIVED`.
    #[graphql(default = false)]
    silent: bool,
}

/// The input object for creating a new project
#[derive(InputObject)]
#[graphql(name = "ProjectCreateInputGQL")]
pub struct ProjectCreateInputGQL {
    /// The external metadata being used to create the project
    metadata: ProjectCreateMetadataInputGQL,
    /// The roles list for the project
    ///
    /// When not being provided, the system will automatically create new one depending on the project type
    roles: Option<Vec<ProjectRoleInputGQL>>,
    /// The assignees for the project
    ///
    /// To not assign anyone to specific (or all) roles, just do not include the role in this list
    assignees: Vec<ProjectAssigneeInputGQL>,
    /// The poster image
    poster: Option<Upload>,
    /// The poster color (rgb color in integer format)
    poster_color: Option<u32>,
    /// The aliases to be added to the project.
    ///
    /// If provided, the aliases from metadata will be ignored
    #[graphql(validator(custom = "super::NonEmptyValidator"))]
    aliases: Option<Vec<String>>,
    /// Default locale for generated role names when `roles` is omitted (defaults to `"id"`)
    locale: Option<String>,
    /// Create a role for the project in the linked Discord server
    ///
    /// The project has no `DISCORD_ROLE` integration if that did not work
    #[graphql(default)]
    create_discord_role: bool,
}

/// The input object for update a project
///
/// All fields optional, only provide the fields that you want to update
///
/// The update will be done in this order:
/// 0. Update title, aliases, etc.
/// 1. Update the roles
/// 2. Update the assignees
/// 3. Sync metadata (if needed)
/// 4. Update the progress
/// 5. Update the poster + poster color
#[derive(InputObject)]
#[graphql(name = "ProjectUpdateInputGQL")]
pub struct ProjectUpdateInputGQL {
    /// The title of the project
    #[graphql(validator(min_length = 1))]
    title: Option<String>,
    /// The aliases for the project
    ///
    /// Providing empty list will remove all aliases
    #[graphql(validator(custom = "super::NonEmptyValidator"))]
    aliases: Option<Vec<String>>,
    /// The modified roles list for the project
    roles: Option<Vec<ProjectRoleUpdateInputGQL>>,
    /// The modfied assignees for the project
    assignees: Option<Vec<ProjectAssigneeUpdateInputGQL>>,
    /// The list of integration to add, update, or remove
    #[graphql(validator(custom = "IntegrationValidator::new()"))]
    integrations: Option<Vec<IntegrationInputGQL>>,
    /// The poster image
    poster: Option<Upload>,
    /// The poster color (rgb color in integer format)
    poster_color: Option<u32>,
    /// The status of the project.
    ///
    /// The only thing that can be modified when project is "ARCHIVED" is this field.
    ///
    /// When you're providing this, all other fields will be ignored.
    status: Option<ProjectStatusGQL>,
    /// Synchronize the project with external metadata
    ///
    /// This will update the progress count.
    ///
    /// The behaviour are like this:
    /// - When a new item is found, it will be added to the end of the list
    /// - When an item is removed, if no progress (or released), it will be removed
    /// - All items will have their scheduled date updated
    ///
    /// Default to `false`
    #[graphql(default = false, name = "syncMetadata")]
    sync_metadata: bool,
    /// The progress update for the project
    ///
    /// This will only update the progress, to add or remove items use `updateProjectProgressAdd` / `updateProjectProgressRemove`.
    progress: Option<Vec<ProjectProgressUpdateInputGQL>>,
}

impl ProjectUpdateInputGQL {
    /// Check if any field is set
    fn is_any_set(&self) -> bool {
        is_string_set(&self.title)
            || self.aliases.is_some()
            || self.status.is_some()
            || is_vec_set(&self.roles)
            || is_vec_set(&self.assignees)
            || self.sync_metadata
            || is_vec_set(&self.progress)
            || self.poster.is_some()
            || self.poster_color.is_some()
            || is_vec_set(&self.integrations)
    }
}

/// The input object for adding a project progress item manually.
///
/// When a pre-existing item is updated, the system will update it instead of adding a new one.
///
/// Note: This can make the system out of sync with the external metadata.
#[derive(InputObject)]
#[graphql(name = "ProgressCreateInputGQL")]
pub struct ProgressCreateInputGQL {
    /// The item number
    number: u64,
    /// Scheduled release/airing date of the item
    #[graphql(name = "scheduledAt")]
    scheduled_at: Option<DateTimeGQL>,
    /// Optional title for the item (e.g. "Chapter 1" or "Route A")
    #[graphql(validator(chars_max_length = 128))]
    title: Option<String>,
}

#[derive(Clone, Debug)]
struct ExternalMediaFetchProgressResult {
    number: u32,
    aired_at: Option<jiff::Timestamp>,
}

struct ExternalMediaFetchResult {
    title: String,
    integrations: Vec<showtimes_db::m::IntegrationId>,
    progress: Vec<ExternalMediaFetchProgressResult>,
    aliases: Vec<String>,
    kind: showtimes_db::m::ProjectType,
    poster_url: Option<String>,
}

/// The first of the English, romanized and original title, and the others as aliases
fn pick_title(titles: [Option<String>; 3]) -> Option<(String, Vec<String>)> {
    let mut found: Vec<String> = Vec::new();
    for title in titles.into_iter().flatten() {
        if !title.trim().is_empty() && !found.contains(&title) {
            found.push(title);
        }
    }
    let mut found = found.into_iter();
    Some((found.next()?, found.collect()))
}

fn unix_to_timestamp(unix: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_second(unix).unwrap()
}

fn fuzzy_yyyy_mm_dd_to_timestamp(date: &str) -> Option<jiff::Timestamp> {
    let parts: Vec<&str> = date.split('-').collect();
    let year: Option<i16> = parts.first().and_then(|y| y.parse().ok());
    let month: Option<i8> = parts.get(1).and_then(|m| m.parse().ok());
    let day: Option<i8> = parts.get(2).and_then(|d| d.parse().ok());

    // If all None, return None
    match (year, month, day) {
        (Some(year), Some(month), Some(day)) => jiff::civil::Date::new(year, month, day)
            .and_then(|date| date.to_zoned_datetime(JST_TZ.clone()))
            .map(|dt| dt.timestamp())
            .ok(),
        _ => None,
    }
}

async fn fetch_metadata_via_anilist(
    ctx: &async_graphql::Context<'_>,
    input: &ProjectCreateMetadataInputGQL,
) -> async_graphql::Result<ExternalMediaFetchResult> {
    let id_fetch =
        input
            .id
            .parse::<i32>()
            .extend_error(GQLErrorCode::MetadataAnilistInvalidId, |e| {
                e.set("id", input.id.clone());
                e.set("source", "anilist");
            })?;

    let anilist = ctx.data_unchecked::<Arc<showtimes_metadata::AnilistProvider>>();

    let (anilist_info, mut air_sched) = anilist.get_media(id_fetch).await.map_err(|err| {
        GQLError::new(err.to_string(), GQLErrorCode::MetadataAnilistRequestError).extend(|e| {
            e.set("id", id_fetch);
            e.set("source", "anilist");
        })
    })?;

    let mut integrations = vec![showtimes_db::m::IntegrationId::new(
        id_fetch.to_string(),
        showtimes_db::m::IntegrationType::ProviderAnilist,
    )];
    if let Some(mal_id) = anilist_info.id_mal {
        integrations.push(showtimes_db::m::IntegrationId::new(
            mal_id.to_string(),
            showtimes_db::m::IntegrationType::ProviderAnilistMal,
        ));
    }

    let titles = anilist_info.title.clone();
    let (title, aliases) =
        pick_title([titles.english, titles.romaji, titles.native]).ok_or_else(|| {
            GQLError::new(
                "No title found from metadata".to_string(),
                GQLErrorCode::MetadataError,
            )
            .extend(|e| {
                e.set("id", id_fetch);
                e.set("source", "anilist");
            })
        })?;

    let mut merged_episodes: Vec<ExternalMediaFetchProgressResult> = vec![];
    let mut current_page = 1;
    loop {
        let schedules = air_sched.airing_schedules.iter();
        merged_episodes.extend(schedules.map(|sched| ExternalMediaFetchProgressResult {
            number: sched.episode as u32,
            aired_at: Some(unix_to_timestamp(sched.airing_at)),
        }));
        if !air_sched.page_info.has_next_page {
            break;
        }

        current_page += 1;
        air_sched = anilist
            .get_airing_schedules(id_fetch, Some(current_page))
            .await
            .map_err(|err| {
                GQLError::new(err.to_string(), GQLErrorCode::MetadataAnilistRequestError).extend(
                    |e| {
                        e.set("id", id_fetch);
                        e.set("page", current_page);
                        e.set("when", "airing_schedules");
                        e.set("source", "anilist");
                    },
                )
            })?;
    }

    let est_episode = match anilist_info.kind {
        showtimes_metadata::m::AnilistMediaType::Anime => {
            let episode_count = anilist_info
                .episodes
                .unwrap_or_else(|| input.total_count.unwrap_or(0));
            if episode_count < 1 {
                return GQLError::new(
                    "No episodes found from metadata".to_string(),
                    GQLErrorCode::MetadataNoEpisodesFound,
                )
                .extend(|e| {
                    e.set("id", id_fetch);
                    e.set("source", "anilist");
                })
                .into();
            }

            episode_count
        }
        showtimes_metadata::m::AnilistMediaType::Manga => anilist_info
            .total_count()
            .unwrap_or_else(|| input.total_count.unwrap_or(0)),
    };

    let start_time = match (anilist_info.start_date, input.start_date) {
        (_, Some(start_date)) => *start_date,
        (Some(fuzzy_start), _) => fuzzy_start.into_timestamp().ok_or_else(|| {
            GQLError::new(
                "Invalid fuzzy date from Anilist, please provide override".to_string(),
                GQLErrorCode::MetadataUnableToParseDate,
            )
            .extend(|e| {
                e.set("id", id_fetch);
                e.set("date", fuzzy_start.to_string());
                e.set("source", "anilist");
            })
        })?,
        _ => {
            return GQLError::new(
                "No start date found from metadata".to_string(),
                GQLErrorCode::MetadataNoStartDate,
            )
            .extend(|e| {
                e.set("id", id_fetch);
                e.set("source", "anilist");
            })
            .into();
        }
    };

    let is_movie = matches!(anilist_info.format, AnilistMediaFormat::Movie);
    if merged_episodes.is_empty() && est_episode > 0 && !is_movie {
        // Extrapolate the episodes, we separate the episode start date by 1 week
        let mut current_time = start_time.to_zoned_datetime(JST_TZ.clone());
        for i in 1..=est_episode {
            merged_episodes.push(ExternalMediaFetchProgressResult {
                number: i as u32,
                aired_at: Some(current_time.timestamp()),
            });

            current_time = current_time.saturating_add(1.weeks());
        }
    }

    merged_episodes.sort_by_key(|a| a.number);

    match anilist_info.format {
        showtimes_metadata::m::AnilistMediaFormat::Tv
        | showtimes_metadata::m::AnilistMediaFormat::TvShort
        | showtimes_metadata::m::AnilistMediaFormat::OVA
        | showtimes_metadata::m::AnilistMediaFormat::ONA => {
            // All of this requires episode information
            if merged_episodes.is_empty() {
                return GQLError::new(
                    "No episodes found from metadata".to_string(),
                    GQLErrorCode::MetadataNoEpisodesFound,
                )
                .extend(|e| {
                    e.set("id", id_fetch);
                    e.set("source", "anilist");
                })
                .into();
            }

            // Check the episode range if all exists
            let first_ep = merged_episodes[0].clone();
            let last_ep = merged_episodes
                .clone()
                .last()
                .expect("No last episode even though it should exist")
                .clone();
            if first_ep.number > 1 {
                // Extrapolate backward, use this episode start as all the previous episodes
                // This handle weird situation with something like Frieren in Anilist
                for i in 1..first_ep.number {
                    merged_episodes.push(ExternalMediaFetchProgressResult {
                        number: i,
                        aired_at: first_ep.aired_at,
                    });
                }
            }

            let est_ep_u32: u32 = est_episode.try_into().unwrap();
            if last_ep.number < est_ep_u32 {
                // Extrapolate forward, use the last episode start as the basis
                let mut last_ep_start = last_ep
                    .aired_at
                    .map(|last| last.to_zoned_datetime(JST_TZ.clone()));
                for i in (last_ep.number + 1)..=est_ep_u32 {
                    let aired_at = match last_ep_start {
                        Some(last) => {
                            let pushed = last.saturating_add(1.weeks());
                            last_ep_start = Some(pushed.clone());
                            Some(pushed)
                        }
                        None => None,
                    };
                    merged_episodes.push(ExternalMediaFetchProgressResult {
                        number: i,
                        aired_at: aired_at.map(|d| d.timestamp()),
                    });
                }
            }
        }
        _ => {
            // Everything else, create single entry
            if merged_episodes.is_empty() {
                merged_episodes.push(ExternalMediaFetchProgressResult {
                    number: 1,
                    aired_at: Some(start_time),
                });
            }
            // The schedule has a movie once, also when it has parts
            if is_movie {
                set_count(
                    &mut merged_episodes,
                    est_episode as u32,
                    showtimes_db::m::ProjectType::Movies,
                );
            }
        }
    }

    // Final sort
    merged_episodes.sort_by_key(|a| a.number);

    let media_kind = match anilist_info.format.with_episodes(merged_episodes.len()) {
        AnilistMediaFormat::Tv | AnilistMediaFormat::TvShort | AnilistMediaFormat::ONA => {
            showtimes_db::m::ProjectType::Series
        }
        AnilistMediaFormat::Movie => showtimes_db::m::ProjectType::Movies,
        AnilistMediaFormat::Special | AnilistMediaFormat::OVA | AnilistMediaFormat::Music => {
            showtimes_db::m::ProjectType::OVAs
        }
        AnilistMediaFormat::Manga | AnilistMediaFormat::OneShot => {
            showtimes_db::m::ProjectType::Manga
        }
        AnilistMediaFormat::Novel => showtimes_db::m::ProjectType::LightNovel,
    };

    let poster_url = anilist_info.cover_image.get_image();

    Ok(ExternalMediaFetchResult {
        title,
        integrations,
        progress: merged_episodes,
        aliases,
        kind: media_kind,
        poster_url,
    })
}

async fn fetch_metadata_via_vndb(
    ctx: &async_graphql::Context<'_>,
    input: &ProjectCreateMetadataInputGQL,
) -> async_graphql::Result<ExternalMediaFetchResult> {
    let vndb_loader = ctx
        .data_opt::<Arc<showtimes_metadata::VndbProvider>>()
        .ok_or_else(|| {
            GQLError::new(
                "VNDB is not configured on this server",
                GQLErrorCode::MetadataUnknownSource,
            )
        })?;

    // VNDB has the "v" as a part of the ID, but people often leave it out
    let number = input.id.trim_start_matches('v');
    if number.parse::<u64>().is_err() {
        return GQLError::new(
            "VNDB ID must be a number, with or without a 'v' before it",
            GQLErrorCode::MetadataVNDBInvalidId,
        )
        .extend(|e| {
            e.set("id", &input.id);
            e.set("source", "vndb");
        })
        .into();
    }
    let input_id = &format!("v{number}");

    let vndb_info = vndb_loader.get(input_id).await.map_err(|err| {
        GQLError::new(err.to_string(), GQLErrorCode::MetadataVNDBRequestError).extend(|e| {
            e.set("id", input_id);
            e.set("source", "vndb");
        })
    })?;

    let integrations = vec![showtimes_db::m::IntegrationId::new(
        input_id.clone(),
        showtimes_db::m::IntegrationType::ProviderVndb,
    )];

    let original = vndb_info.get_original_title();
    let (title, aliases) = pick_title([
        vndb_info.get_english_title(),
        original.as_ref().and_then(|title| title.latin.clone()),
        original
            .map(|title| title.title)
            .or_else(|| vndb_info.get_main_title()),
    ])
    .ok_or_else(|| {
        GQLError::new(
            "No title found from metadata".to_string(),
            GQLErrorCode::MetadataError,
        )
        .extend(|e| {
            e.set("id", input_id);
            e.set("source", "vndb");
        })
    })?;

    let aired_at = vndb_info
        .released
        .and_then(|d| fuzzy_yyyy_mm_dd_to_timestamp(&d));

    let poster_url = vndb_info.image.url;

    Ok(ExternalMediaFetchResult {
        title,
        integrations,
        progress: vec![ExternalMediaFetchProgressResult {
            number: 1,
            aired_at,
        }],
        aliases,
        kind: showtimes_db::m::ProjectType::VisualNovel,
        poster_url: Some(poster_url),
    })
}

async fn fetch_metadata_via_tmdb(
    ctx: &async_graphql::Context<'_>,
    input: &ProjectCreateMetadataInputGQL,
) -> async_graphql::Result<ExternalMediaFetchResult> {
    // TMDb request for ID requires a prefix of movies: or tv: to be valid
    let input_id = input.id.parse::<i32>().map_err(|_| {
        GQLError::new("Invalid TMDb ID", GQLErrorCode::MetadataTMDbInvalidId).extend(|e| {
            e.set("id", input.id.clone());
            e.set("source", "tmdb");
        })
    })?;
    let tmdb_loader = ctx
        .data_opt::<Arc<showtimes_metadata::TMDbProvider>>()
        .ok_or_else(|| {
            GQLError::new(
                "TMDb is not configured on this server",
                GQLErrorCode::MetadataUnknownSource,
            )
        })?;

    let tmdb_info = tmdb_loader
        .get_movie_details(input_id)
        .await
        .map_err(|err| {
            GQLError::new(err.to_string(), GQLErrorCode::MetadataTMDbRequestError).extend(|e| {
                e.set("id", input_id);
                e.set("source", "tmdb");
            })
        })?;

    let integrations = vec![showtimes_db::m::IntegrationId::new(
        input_id.to_string(),
        showtimes_db::m::IntegrationType::ProviderTmdb,
    )];

    let poster_url = tmdb_info.poster_url();

    // The first one is in English, and TMDb has no romanized titles
    let (title, aliases) = pick_title([
        tmdb_info.title.clone(),
        None,
        tmdb_info.original_title.clone(),
    ])
    .ok_or_else(|| {
        GQLError::new(
            "No title found from metadata".to_string(),
            GQLErrorCode::MetadataError,
        )
        .extend(|e| {
            e.set("id", input_id);
            e.set("source", "tmdb");
        })
    })?;

    let aired_at = tmdb_info
        .release_date
        .and_then(|d| fuzzy_yyyy_mm_dd_to_timestamp(&d));

    Ok(ExternalMediaFetchResult {
        title,
        integrations,
        progress: vec![ExternalMediaFetchProgressResult {
            number: 1,
            aired_at,
        }],
        aliases,
        kind: showtimes_db::m::ProjectType::Movies,
        poster_url,
    })
}

fn project_not_found(id: Ulid) -> GQLError {
    GQLError::new("Project not found", GQLErrorCode::ProjectNotFound)
        .extend(|e| e.set("id", id.to_string()))
}

/// Everyone on a project may mark their own role as done, and the QC may release or explain a delay.
/// Nothing else.
fn staff_may_update(project: &Project, user: Ulid, input: &ProjectUpdateInputGQL) -> bool {
    // Every field is listed, so a new one is not allowed by accident
    let ProjectUpdateInputGQL {
        title: None,
        aliases: None,
        roles: None,
        assignees: None,
        integrations: None,
        poster: None,
        poster_color: None,
        status: None,
        sync_metadata: false,
        progress: Some(items),
    } = input
    else {
        return false;
    };
    let has_role = |key: &str| {
        let mut assignees = project.assignees.iter();
        assignees.any(|assignee| assignee.key() == key && assignee.actor() == Some(user))
    };
    // Who does it only in one item can do the same there
    let does = |number: u64, key: &str| {
        let item = project.find_progress(number);
        let mut statuses = item.iter().flat_map(|item| &item.statuses);
        has_role(key) || statuses.any(|s| s.key() == key && s.substitute == Some(user))
    };

    items.iter().all(|item| {
        let ProjectProgressUpdateInputGQL {
            number,
            finished,
            scheduled_at: None,
            unset_schedule: None,
            follow_source: None,
            title: None,
            delay_reason,
            unset_delay,
            release_url,
            statuses,
            silent: _,
        } = item
        else {
            return false;
        };
        let mut statuses = statuses.iter().flatten();
        let needs_qc = finished.is_some()
            || delay_reason.is_some()
            || unset_delay.is_some()
            || release_url.is_some();
        (!needs_qc || does(*number, "QC"))
            && statuses
                .all(|status| status.substitute.is_undefined() && does(*number, &status.role))
    })
}

async fn find_project(
    ctx: &async_graphql::Context<'_>,
    id: Ulid,
) -> async_graphql::Result<Project> {
    let loader = ctx.data_unchecked::<DataLoader<ProjectDataLoader>>();
    Ok(loader
        .load_one(id)
        .await?
        .ok_or_else(|| project_not_found(id))?)
}

/// Get a project, but only if the user may change it
async fn load_project(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: Ulid,
) -> async_graphql::Result<Project> {
    let project = find_project(ctx, id).await?;
    refuse_outsider(ctx, user, &project).await?;
    Ok(project)
}

async fn refuse_outsider(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    project: &Project,
) -> async_graphql::Result<()> {
    let id = project.id;
    let server =
        server_with_privilege(ctx, user, project.creator, UserPrivilege::ProjectManager).await?;
    let member = server.owners.iter().find(|o| o.id == user.id);
    if user.kind == UserKind::User
        && member.is_some_and(|m| m.privilege == UserPrivilege::ProjectManager && !m.has_id(id))
    {
        return GQLError::new(
            "User not allowed to manage project",
            GQLErrorCode::UserInsufficientPrivilege,
        )
        .extend(|e| {
            e.set("id", id.to_string());
            e.set("server", server.id.to_string());
            e.set("is_in_server", true);
        })
        .into();
    }

    Ok(())
}

fn refuse_archived(project: &Project) -> async_graphql::Result<()> {
    if project.status == ProjectStatus::Archived {
        return GQLError::new("Project is archived", GQLErrorCode::ProjectArchived)
            .extend(|e| e.set("id", project.id.to_string()))
            .into();
    }
    Ok(())
}

/// Lock a project together with the ones it is kept in sync with.
///
/// The project itself comes first.
async fn lock_projects(tx: &mut PgConnection, id: Ulid) -> async_graphql::Result<Vec<Project>> {
    let mut ids = vec![id];
    let syncs = collabs::find_syncs_by_projects(&mut *tx, &[id])
        .await
        .db_error(GQLErrorCode::ServerSyncRequestFails)?;
    for target in syncs.iter().flat_map(|sync| &sync.projects) {
        if target.project != id {
            ids.push(target.project);
        }
    }

    let mut locked = projects::find_for_update(tx, &ids)
        .await
        .db_error(GQLErrorCode::ProjectRequestFails)?;
    let index = locked
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(|| project_not_found(id))?;
    locked.swap(0, index);
    Ok(locked)
}

/// Save a changed project, with an event for everything that is different now
async fn save_changes(
    tx: &mut PgConnection,
    events: &mut Events,
    batch: Ulid,
    old: &Project,
    project: &mut Project,
    is_silent: impl Fn(&ProjectChange) -> bool,
) -> async_graphql::Result<()> {
    for change in ProjectChange::find_all(old, project) {
        let silent = is_silent(&change);
        events.push(
            EventKind::ProjectChanged,
            ProjectChangedEvent::new(project, batch, silent, change),
        );
    }
    projects::save(tx, project)
        .await
        .db_error(GQLErrorCode::ProjectUpdateError)
}

/// Make the same change to the progress items of a project and the ones it is kept in sync with
async fn change_progress(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: Ulid,
    change: impl Fn(&mut Project) -> async_graphql::Result<()>,
) -> async_graphql::Result<ProjectGQL> {
    load_project(ctx, user, id).await?;

    let mut tx = begin(ctx).await?;
    let mut locked = lock_projects(&mut tx, id).await?;
    refuse_archived(&locked[0])?;

    let mut events = events_by(ctx, user);
    let batch = ulid_serializer::default();
    for project in &mut locked {
        let old = project.clone();
        change(project)?;
        let silent = project.id != id && project.status == ProjectStatus::Archived;
        save_changes(&mut tx, &mut events, batch, &old, project, |_| silent).await?;
    }
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ProjectUpdateError)?;

    Ok(ProjectGQL::from(&locked[0]))
}

pub async fn mutate_projects_create(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    input: ProjectCreateInputGQL,
) -> async_graphql::Result<ProjectGQL> {
    let usr_loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();

    // Check perms
    let srv = server_with_privilege(ctx, user, *id, UserPrivilege::Manager).await?;

    // Fetch all assignees
    let assignee_keys = input
        .assignees
        .iter()
        .map(|a| *a.id)
        .collect::<Vec<showtimes_shared::ulid::Ulid>>();
    let all_assignees = usr_loader.load_many(assignee_keys).await?;

    // Fetch metadata
    let mut metadata = match input.metadata.kind {
        ExternalSearchSource::Anilist => fetch_metadata_via_anilist(ctx, &input.metadata).await?,
        ExternalSearchSource::Vndb => fetch_metadata_via_vndb(ctx, &input.metadata).await?,
        ExternalSearchSource::TMDb => fetch_metadata_via_tmdb(ctx, &input.metadata).await?,
    };
    if let Some(count) = input.metadata.total_count {
        set_count(&mut metadata.progress, count as u32, metadata.kind);
    }

    let all_roles = match &input.roles {
        Some(roles) => {
            let mut roles_list: Vec<showtimes_db::m::Role> = vec![];
            for (idx, role) in roles.iter().enumerate() {
                let mut role_map = showtimes_db::m::Role::new(role.key.clone(), role.name.clone())
                    .map_err(|e_root| {
                        GQLError::new(e_root.to_string(), GQLErrorCode::InvalidRequest).extend(
                            |e| {
                                e.set("server", srv.id.to_string());
                                e.set("index", idx);
                                e.set("key", role.key.clone());
                                e.set("name", role.name.clone());
                                e.set("mode", "create_role");
                            },
                        )
                    })?;
                if let Some(translations) = &role.translations {
                    role_map.set_translations(collect_role_translations(translations));
                }
                roles_list.push(role_map.with_order(role.order.unwrap_or(idx as i32)));
            }

            roles_list
        }
        None => {
            let proj_kind: showtimes_db::m::ProjectKind = metadata.kind.into();
            let locale = input.locale.as_deref().unwrap_or("id");
            proj_kind.default_roles_for(locale)
        }
    };

    // Create the assignees
    let assignees = all_roles
        .iter()
        .map(|role| {
            let assignee = input.assignees.iter().find(|a| a.role == role.key());
            let user = assignee.and_then(|a| all_assignees.get(&*a.id));
            showtimes_db::m::RoleAssignee::new(role.key(), user.map(|u| u.id)).map_err(|err| {
                GQLError::new(err.to_string(), GQLErrorCode::InvalidRequest).extend(|e| {
                    e.set("server", srv.id.to_string());
                    e.set("role", role.key());
                })
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    // Create the progress
    let mut all_progress: Vec<showtimes_db::m::ProjectProgress> = vec![];
    for item in metadata.progress {
        let mut progress =
            showtimes_db::m::ProjectProgress::new_with_roles(item.number as u64, false, &all_roles);
        progress.set_scheduled_at(item.aired_at);
        all_progress.push(progress);
    }
    if let Some(start) = &input.metadata.start_date {
        move_start(&mut all_progress, **start);
    }

    let mut project = showtimes_db::m::Project::new(&metadata.title, metadata.kind, srv.id)
        .map_err(|err| {
            GQLError::new(err.to_string(), GQLErrorCode::ProjectInitError).extend(|e| {
                e.set("server", srv.id.to_string());
                e.set("title", &metadata.title);
            })
        })?;
    project.roles = all_roles;
    project.assignees = assignees;
    project.progress = all_progress;
    if let Some(aliases) = &input.aliases
        && !aliases.is_empty()
    {
        project.aliases = aliases.clone();
    } else {
        project.aliases = metadata.aliases;
    }
    project.integrations = metadata.integrations;

    // Store the poster
    let uploaded = match (input.poster, metadata.poster_url) {
        (Some(upload), _) => {
            Some(store_image(ctx, upload, project.id, "cover", Some(srv.id)).await?)
        }
        (None, Some(url)) => {
            let content = download_cover(&url).await?;
            let extension = detect_format(&content).map_or("jpg", |f| f.as_extension());
            let image = store_image_content(
                ctx,
                content.clone(),
                project.id,
                "cover",
                extension,
                Some(srv.id),
            )
            .await?;
            Some((image, content))
        }
        (None, None) => None,
    };
    let (image, color) = match uploaded {
        Some((image, content)) => (image, dominant_color(content).await?),
        None => (
            ImageMetadata::new(
                FsFileKind::Invalids.to_name(),
                "project",
                "default.png",
                "png",
                None::<String>,
            ),
            None,
        ),
    };
    project.poster = showtimes_db::m::Poster::new_with_color(
        image,
        input.poster_color.or(color).unwrap_or(16614485),
    );

    let mut guilds = srv.integrations.iter();
    if input.create_discord_role
        && let Some(guild) = guilds.find(|i| *i.kind() == IntegrationType::DiscordGuild)
    {
        let discord = ctx.data_unchecked::<Arc<DiscordClient>>();
        let color = project.poster.color.unwrap_or_default();
        match discord.create_role(guild.id(), &project.title, color).await {
            Ok(role) => {
                let role = role.map(|id| IntegrationId::new(id, IntegrationType::DiscordRole));
                project.integrations.extend(role);
            }
            // The project is what matters
            Err(err) => tracing::warn!("Failed to create a role in the guild of {}: {err}", srv.id),
        }
    }

    let mut tx = begin(ctx).await?;
    projects::save(&mut tx, &mut project)
        .await
        .db_error(GQLErrorCode::ProjectCreateError)?;
    let mut events = events_by(ctx, user);
    events.push_in(
        project.creator,
        Some(project.id),
        EventKind::ProjectCreated,
        ProjectCreatedEvent::from(&project),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ProjectCreateError)?;

    Ok(ProjectGQL::from(&project))
}

pub(crate) async fn download_cover(url: &str) -> async_graphql::Result<Vec<u8>> {
    let ua_ver = format!(
        "showtimes-rs-gql/{} (+https://github.com/naoTimesdev/showtimes-rs)",
        env!("CARGO_PKG_VERSION")
    );
    let mut header_maps = reqwest::header::HeaderMap::new();
    header_maps.insert(
        reqwest::header::USER_AGENT,
        reqwest::header::HeaderValue::from_str(&ua_ver).map_err(|_| {
            GQLError::new(
                "Failed to parse user agent for downloading cover",
                GQLErrorCode::MetadataClientError,
            )
            .extend(|f| {
                f.set("url", url);
            })
        })?,
    );

    let client = reqwest::ClientBuilder::new()
        .http2_adaptive_window(true)
        .default_headers(header_maps)
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| {
            GQLError::new(
                "Failed to create request client for downloading cover",
                GQLErrorCode::MetadataClientError,
            )
            .extend(|f| {
                f.set("url", url);
                f.set("original", format!("{e}"));
            })
        })?;

    let resp = client.get(url).send().await.map_err(|e| {
        GQLError::new(
            "Failed to fetch cover from url",
            GQLErrorCode::MetadataClientError,
        )
        .extend(|f| {
            f.set("url", url);
            f.set("original", format!("{e}"));
        })
    })?;

    if !resp.status().is_success() {
        return Err(GQLError::new(
            format!("Failed to download cover: {url}"),
            GQLErrorCode::MetadataPosterError,
        )
        .extend(|f| {
            f.set("url", url);
            f.set("status_code", resp.status().as_u16());
        })
        .into());
    }

    let bytes = resp.bytes().await.map_err(|e| {
        GQLError::new(
            format!("Failed to process cover bytes: {url}"),
            GQLErrorCode::MetadataPosterError,
        )
        .extend(|f| {
            f.set("url", url);
            f.set("original", format!("{e}"));
        })
    })?;
    let bytes_map = bytes.to_vec();
    Ok(bytes_map)
}

pub async fn mutate_projects_delete(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
) -> async_graphql::Result<OkResponse> {
    let loader = ctx.data_unchecked::<DataLoader<ProjectDataLoader>>();
    let project = loader
        .load_one(*id)
        .await?
        .ok_or_else(|| project_not_found(*id))?;
    server_with_privilege(ctx, user, project.creator, UserPrivilege::Manager).await?;

    let mut tx = begin(ctx).await?;
    let project = lock_projects(&mut tx, *id).await?.swap_remove(0);

    let mut events = events_by(ctx, user);
    let syncs = collabs::find_syncs_by_projects(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerSyncRequestFails)?;
    push_collab_left(&mut events, &syncs, |p| p.project == *id);
    let invites = collabs::find_invites_by_projects(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerInviteRequestFails)?;
    for invite in &invites {
        events.push_in(
            project.creator,
            Some(project.id),
            EventKind::CollaborationRetracted,
            CollabRetractedEvent::new(invite, project.creator),
        );
    }

    projects::delete(&mut tx, &[*id])
        .await
        .db_error(GQLErrorCode::ProjectDeleteError)?;
    events.push(
        EventKind::ProjectDeleted,
        ProjectDeletedEvent::from(&project).with_shared(!syncs.is_empty()),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ProjectDeleteError)?;

    // A project copied by a collaboration still shows the poster of the original
    let poster = &project.poster.image;
    if poster.kind == FsFileKind::Images.to_name() && poster.key == project.id.to_string() {
        let deleted = ctx
            .data_unchecked::<Arc<FsPool>>()
            .file_delete(
                poster.key.clone(),
                &poster.filename,
                poster.parent.as_deref(),
                Some(FsFileKind::Images),
            )
            .await;
        // The project is gone already, so a leftover image is no reason to fail
        if let Err(err) = deleted {
            tracing::warn!("Failed to delete the poster of project {}: {err}", *id);
        }
    }

    Ok(OkResponse::ok("Project deleted"))
}

/// The main color of a poster. One without a color is still fine
pub(crate) async fn dominant_color(content: Vec<u8>) -> async_graphql::Result<Option<u32>> {
    let colors = tokio::task::spawn_blocking(move || {
        showtimes_metadata::image::get_dominant_colors(&content)
    })
    .await?;
    Ok(colors.ok().and_then(|colors| colors.first().copied()))
}

/// Let a new project have as many items as someone chose, whatever its source says
fn set_count(
    items: &mut Vec<ExternalMediaFetchProgressResult>,
    count: u32,
    kind: showtimes_db::m::ProjectType,
) {
    items.retain(|item| item.number <= count);
    let last = items.last().map_or(0, |item| item.number);
    let mut date = items.last().and_then(|item| item.aired_at);
    for number in last + 1..=count {
        date = match kind {
            showtimes_db::m::ProjectType::Series => date.map(|date| {
                let next = date.to_zoned_datetime(JST_TZ.clone());
                next.saturating_add(1.weeks()).timestamp()
            }),
            // All parts are in the cinema at once
            showtimes_db::m::ProjectType::Movies => date,
            _ => None,
        };
        items.push(ExternalMediaFetchProgressResult {
            number,
            aired_at: date,
        });
    }
}

/// Let a new project start on another day than its source says, at the same time of the day
fn move_start(progress: &mut [ProjectProgress], start: jiff::Timestamp) {
    let day = |date: jiff::Timestamp| date.to_zoned_datetime(JST_TZ.clone()).date();
    let Some(first) = progress.iter().find_map(|item| item.scheduled_at) else {
        if let Some(item) = progress.first_mut() {
            item.schedule_manually(Some(start));
        }
        return;
    };
    let days = (day(start) - day(first)).get_days();
    if days == 0 {
        return;
    }
    for item in progress {
        if let Some(date) = item.scheduled_at {
            let moved = date.to_zoned_datetime(JST_TZ.clone());
            let moved = moved.saturating_add(days.days());
            item.schedule_manually(Some(moved.timestamp()));
        }
    }
}

/// Follow the source of the project, but keep what someone chose or started already
fn sync_progress(project: &mut Project, source: &[ExternalMediaFetchProgressResult]) {
    // Someone chose if a movie is worked on in parts
    let has_fixed_count = matches!(project.kind, showtimes_db::m::ProjectType::Movies);
    for item in source {
        let number = item.number as u64;
        match (project.find_progress_mut(number), item.aired_at) {
            // The source not knowing a date does not make the old one wrong
            (Some(known), Some(scheduled_at)) if !known.scheduled_manually => {
                known.set_scheduled_at(Some(scheduled_at));
            }
            (Some(_), _) => {}
            (None, _) if has_fixed_count => {}
            (None, Some(scheduled_at)) => {
                project.add_progress_with_number_and_date(number, scheduled_at);
            }
            (None, None) => project.add_progress_with_number(number),
        }
    }
    project.progress.retain(|item| {
        has_fixed_count
            || item.is_progressing()
            || item.is_finished()
            || item.scheduled_manually
            || source.iter().any(|e| e.number as u64 == item.number)
    });
}

/// Update a single project
///
/// This will mutate the project in-place so it can be saved later.
fn update_single_project(
    project: &mut showtimes_db::m::Project,
    user: &User,
    input: &ProjectUpdateInputGQL,
    metadata: Option<&ExternalMediaFetchResult>,
    loaded_users: &std::collections::HashMap<showtimes_shared::ulid::Ulid, showtimes_db::m::User>,
    poster: Option<&showtimes_db::m::Poster>,
    is_main: bool,
) -> async_graphql::Result<()> {
    let prj_id = project.id;
    let prj_srv_id = project.creator;

    if is_main {
        if let Some(title) = &input.title {
            project.title = title.clone();
        }
        if let Some(aliases) = &input.aliases {
            project.aliases = aliases.clone();
        }
        update_integrations(
            user,
            &mut project.integrations,
            input.integrations.as_deref().unwrap_or_default(),
        )?;
    }

    // Update roles
    if let Some(roles_update) = &input.roles {
        for role in roles_update {
            match role.action {
                ProjectRoleUpdateAction::Update => {
                    let find_role = project.roles.iter_mut().find(|r| r.key() == role.role.key);
                    if let Some(role_info) = find_role {
                        role_info.set_name(role.role.name.clone());
                        if let Some(order) = role.role.order {
                            role_info.set_order(order);
                        }
                        if let Some(translations) = &role.role.translations {
                            role_info.set_translations(collect_role_translations(translations));
                        }
                    }
                }
                ProjectRoleUpdateAction::Add
                    if project.roles.iter().any(|r| r.key() == role.role.key) =>
                {
                    // Another project in the same collaboration can have it already
                    if is_main {
                        return GQLError::new(
                            format!("Role `{}` exists already", role.role.key),
                            GQLErrorCode::ProjectRoleExists,
                        )
                        .extend(|e| {
                            e.set("id", prj_id.to_string());
                            e.set("key", role.role.key.clone());
                        })
                        .into();
                    }
                }
                ProjectRoleUpdateAction::Add => {
                    let mut new_role =
                        showtimes_db::m::Role::new(role.role.key.clone(), role.role.name.clone())
                            .map_err(|e_root| {
                            GQLError::new(e_root.to_string(), GQLErrorCode::InvalidRequest).extend(
                                |e| {
                                    e.set("id", prj_id.to_string());
                                    e.set("server", prj_srv_id.to_string());
                                    e.set("is_main", is_main);
                                    e.set("key", role.role.key.clone());
                                    e.set("name", role.role.name.clone());
                                },
                            )
                        })?;
                    if let Some(translations) = &role.role.translations {
                        new_role.set_translations(collect_role_translations(translations));
                    }
                    let order = role.role.order.unwrap_or_else(|| {
                        let mut ordered_roles = project.roles.clone();
                        ordered_roles.sort_by_key(|a| a.order());
                        ordered_roles.last().map(|r| r.order()).unwrap_or(0) + 1
                    });
                    project.roles.push(new_role.with_order(order));
                }
                ProjectRoleUpdateAction::Remove => {
                    project.roles.retain(|r| r.key() != role.role.key);
                }
            }
        }

        project.propagate_roles();
    }

    // Update assignees
    if let Some(assignees_update) = &input.assignees {
        for assignee in assignees_update {
            // Depending on the ID, remove or add
            let find_role = project
                .assignees
                .iter_mut()
                .find(|a| a.key() == assignee.role);

            if let Some(role_info) = find_role {
                match &assignee.id {
                    Some(id) => {
                        let user_info = loaded_users.get(&**id).ok_or_else(|| {
                            GQLError::new("User not found", GQLErrorCode::UserNotFound).extend(
                                |e| {
                                    e.set("id", id.to_string());
                                    e.set("project", prj_id.to_string());
                                    e.set("server", prj_srv_id.to_string());
                                    e.set("is_main", is_main);
                                    e.set("role", &assignee.role);
                                    e.set("action", "update");
                                },
                            )
                        })?;

                        role_info.set_actor(Some(user_info.id));
                    }
                    None => {
                        role_info.set_actor(None);
                    }
                }
            }
        }
    }

    for item in input.progress.iter().flatten() {
        let is_known = metadata.is_none_or(|metadata| {
            let mut source = metadata.progress.iter();
            source.any(|e| e.number as u64 == item.number && e.aired_at.is_some())
        });
        if item.follow_source == Some(true)
            && is_known
            && let Some(db_item) = project.find_progress_mut(item.number)
        {
            db_item.scheduled_manually = false;
        }
    }
    if let Some(metadata) = metadata {
        sync_progress(project, &metadata.progress);
    }

    // Update progress
    for item in input.progress.iter().flatten() {
        let Some(db_item) = project.find_progress_mut(item.number) else {
            continue;
        };
        if let Some(true) = item.unset_schedule {
            db_item.schedule_manually(None);
        } else if let Some(scheduled_at) = &item.scheduled_at {
            db_item.schedule_manually(Some(**scheduled_at));
        }
        if let Some(true) = item.unset_delay {
            db_item.clear_delay_reason();
        } else if let Some(delay) = &item.delay_reason {
            db_item.set_delay_reason(delay);
        }
        if let Some(title) = &item.title {
            let title = title.trim();
            db_item.title = (!title.is_empty()).then(|| title.to_string());
        }
        if let Some(finished) = item.finished {
            db_item.set_finished(finished);
        }
        if let Some(url) = &item.release_url
            && db_item.is_finished()
        {
            db_item.release_url = url::Url::parse(url.trim()).ok().map(String::from);
        }
        for status in item.statuses.iter().flatten() {
            let mut statuses = db_item.statuses.iter_mut();
            if let Some(status_info) = statuses.find(|s| s.key() == status.role) {
                if let Some(finished) = status.finished {
                    status_info.set_finished(finished);
                }
                match &status.substitute {
                    MaybeUndefined::Undefined => {}
                    MaybeUndefined::Null => status_info.substitute = None,
                    MaybeUndefined::Value(id) => {
                        let found = loaded_users.get(&**id).ok_or_else(|| {
                            GQLError::new("User not found", GQLErrorCode::UserNotFound)
                                .extend(|e| e.set("id", id.to_string()))
                        })?;
                        status_info.substitute = Some(found.id);
                    }
                }
            }
        }
    }

    // Update poster
    if let Some(poster) = poster {
        project.poster = poster.clone();
    }
    if is_main && let Some(poster_color) = input.poster_color {
        project.poster.color = Some(poster_color);
    }

    Ok(())
}

/// Change only the status, this is how a project gets archived and back
async fn update_status(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: Ulid,
    status: ProjectStatus,
) -> async_graphql::Result<ProjectGQL> {
    let mut tx = begin(ctx).await?;
    let mut project = projects::find_for_update(&mut tx, &[id])
        .await
        .db_error(GQLErrorCode::ProjectRequestFails)?
        .pop()
        .ok_or_else(|| project_not_found(id))?;

    let old = project.clone();
    project.status = status;
    let mut events = events_by(ctx, user);
    let batch = ulid_serializer::default();
    save_changes(&mut tx, &mut events, batch, &old, &mut project, |_| false).await?;
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ProjectUpdateError)?;

    Ok(ProjectGQL::from(&project))
}

pub async fn mutate_projects_update(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    input: ProjectUpdateInputGQL,
) -> async_graphql::Result<ProjectGQL> {
    if !input.is_any_set() {
        return GQLError::new("No fields to update", GQLErrorCode::MissingModification).into();
    }

    let usr_loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();
    let prj_info = find_project(ctx, *id).await?;
    if !staff_may_update(&prj_info, user.id, &input) {
        refuse_outsider(ctx, user, &prj_info).await?;
    }

    // A new status is applied on its own, the other fields are ignored
    if let Some(status) = input.status.map(ProjectStatus::from)
        && status != prj_info.status
    {
        return update_status(ctx, user, *id, status).await;
    }
    refuse_archived(&prj_info)?;

    // Preload all user if we need to update assignees
    let assignees = input.assignees.iter().flatten();
    let assignees = assignees.filter_map(|assignee| assignee.id.as_ref());
    let statuses = input.progress.iter().flatten();
    let statuses = statuses.flat_map(|item| item.statuses.iter().flatten());
    let substitutes = statuses.filter_map(|status| status.substitute.as_opt_ref()?);
    let user_ids: Vec<Ulid> = assignees.chain(substitutes).map(|id| **id).collect();
    let loaded_users = usr_loader.load_many(user_ids).await?;

    let mut metadata_sync: Option<ExternalMediaFetchResult> = None;

    if input.sync_metadata {
        let find_providers = prj_info
            .integrations
            .iter()
            .find(|i| i.kind().is_provider());
        let first_date = prj_info
            .progress
            .first()
            .and_then(|p| p.scheduled_at)
            .map(DateTimeGQL::from);

        if let Some(provider) = find_providers {
            let metadata_res = match provider.kind() {
                showtimes_db::m::IntegrationType::ProviderAnilist => {
                    let in_metadata = ProjectCreateMetadataInputGQL {
                        id: provider.id().to_string(),
                        total_count: Some(prj_info.progress.len() as i32),
                        start_date: first_date,
                        kind: ExternalSearchSource::Anilist,
                    };

                    fetch_metadata_via_anilist(ctx, &in_metadata).await?
                }
                showtimes_db::m::IntegrationType::ProviderVndb => {
                    let in_metadata = ProjectCreateMetadataInputGQL {
                        id: provider.id().to_string(),
                        total_count: Some(prj_info.progress.len() as i32),
                        start_date: first_date,
                        kind: ExternalSearchSource::Vndb,
                    };

                    fetch_metadata_via_vndb(ctx, &in_metadata).await?
                }
                showtimes_db::m::IntegrationType::ProviderTmdb => {
                    let in_metadata = ProjectCreateMetadataInputGQL {
                        id: provider.id().to_string(),
                        total_count: Some(prj_info.progress.len() as i32),
                        start_date: first_date,
                        kind: ExternalSearchSource::TMDb,
                    };

                    fetch_metadata_via_tmdb(ctx, &in_metadata).await?
                }
                _ => {
                    return GQLError::new(
                        format!(
                            "Provider `{}` not supported for metadata sync",
                            provider.kind().to_name()
                        ),
                        GQLErrorCode::MetadataUnknownSource,
                    )
                    .extend(|e| {
                        e.set("id", provider.id());
                        e.set("provider", provider.kind().to_name());
                        e.set("project", prj_info.id.to_string());
                        e.set("server", prj_info.creator.to_string());
                    })
                    .into();
                }
            };

            metadata_sync = Some(metadata_res);
        }
    }

    let poster = match input.poster {
        Some(upload) => {
            let (image, content) =
                store_image(ctx, upload, prj_info.id, "cover", Some(prj_info.creator)).await?;
            Some(showtimes_db::m::Poster {
                image,
                color: dominant_color(content).await?,
            })
        }
        None => None,
    };

    let mut tx = begin(ctx).await?;
    let mut locked = lock_projects(&mut tx, *id).await?;
    refuse_archived(&locked[0])?;

    let mut events = events_by(ctx, user);
    let batch = ulid_serializer::default();
    let silent_items: Vec<u64> = input
        .progress
        .iter()
        .flatten()
        .filter(|item| item.silent)
        .map(|item| item.number)
        .collect();
    for project in &mut locked {
        let is_main = project.id == *id;
        let old = project.clone();
        update_single_project(
            project,
            user,
            &input,
            metadata_sync.as_ref(),
            &loaded_users,
            poster.as_ref().filter(|_| is_main),
            is_main,
        )?;

        let silent = !is_main && project.status == ProjectStatus::Archived;
        save_changes(&mut tx, &mut events, batch, &old, project, |change| {
            let number = change.number();
            silent || number.is_some_and(|number| silent_items.contains(&number))
        })
        .await?;
        if is_main && (poster.is_some() || old.poster.color != project.poster.color) {
            let change = ProjectChange::PosterChanged {
                poster: project.poster.clone(),
            };
            events.push(
                EventKind::ProjectChanged,
                ProjectChangedEvent::new(project, batch, false, change),
            );
        }
    }
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ProjectUpdateError)?;

    Ok(ProjectGQL::from(&locked[0]))
}

fn add_next_progress(
    project: &mut showtimes_db::m::Project,
    count: u64,
) -> async_graphql::Result<()> {
    // Add items from the last progress item
    let mut sorted_items = project.progress.clone();
    sorted_items.sort();
    let last_item = sorted_items.last().ok_or_else(|| {
        GQLError::new(
            "Project has no progress items",
            GQLErrorCode::ProjectEmptyProgress,
        )
        .extend(|e| e.set("id", project.id.to_string()))
    })?;
    let last_date = last_item.scheduled_at;
    let new_items = ((last_item.number + 1)..=(last_item.number + count))
        .enumerate()
        .map(|(idx, n)| {
            let next_date = last_date
                .map(|d| d.to_zoned_datetime(JST_TZ.clone()))
                .map(|d| {
                    let week = (idx as i64) + 1;
                    d.saturating_add(week.weeks()).timestamp()
                });

            let mut item =
                showtimes_db::m::ProjectProgress::new_with_roles(n, false, &project.roles);
            item.set_scheduled_at(next_date);
            item
        })
        .collect::<Vec<showtimes_db::m::ProjectProgress>>();

    // Extend, sort, then replace
    sorted_items.extend(new_items);
    sorted_items.sort();
    project.progress = sorted_items;

    Ok(())
}

pub async fn mutate_projects_progress_add_auto(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    count: u64,
) -> async_graphql::Result<ProjectGQL> {
    change_progress(ctx, user, *id, |project| add_next_progress(project, count)).await
}

fn add_progress(project: &mut showtimes_db::m::Project, items: &[ProgressCreateInputGQL]) {
    for item in items {
        let title = item
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        match (project.find_progress_mut(item.number), &item.scheduled_at) {
            (Some(existing), Some(scheduled_at)) => {
                existing.schedule_manually(Some(**scheduled_at));
                if title.is_some() {
                    existing.title = title;
                }
            }
            (Some(existing), None) => {
                if title.is_some() {
                    existing.title = title;
                }
            }
            (None, Some(scheduled_at)) => {
                project.add_progress_with_number(item.number);
                if let Some(created) = project.find_progress_mut(item.number) {
                    created.schedule_manually(Some(**scheduled_at));
                    created.title = title;
                }
            }
            (None, None) => {
                project.add_progress_with_number(item.number);
                if let Some(created) = project.find_progress_mut(item.number) {
                    created.title = title;
                }
            }
        }
    }
    project.sort_progress();
}

pub async fn mutate_projects_progress_add_manual(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    items: &[ProgressCreateInputGQL],
) -> async_graphql::Result<ProjectGQL> {
    change_progress(ctx, user, *id, |project| {
        add_progress(project, items);
        Ok(())
    })
    .await
}

pub async fn mutate_projects_progress_remove(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    numbers: &[u64],
) -> async_graphql::Result<ProjectGQL> {
    change_progress(ctx, user, *id, |project| {
        project
            .progress
            .retain(|item| !numbers.contains(&item.number));
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_titles_come_first() {
        let pick = |titles: [&str; 3]| pick_title(titles.map(|t| Some(t.to_string())));
        let expected = ("English".to_string(), vec!["Romaji".into(), "原題".into()]);
        assert_eq!(pick(["English", "Romaji", "原題"]), Some(expected));
        // Without one, and the same title twice
        let expected = ("Romaji".to_string(), vec!["原題".to_string()]);
        assert_eq!(pick(["", "Romaji", "原題"]), Some(expected));
        assert_eq!(
            pick(["Same", "Same", "Same"]),
            Some(("Same".into(), vec![]))
        );
        assert_eq!(pick_title([None, None, None]), None);
    }

    #[test]
    fn a_new_project_has_the_chosen_count() {
        let at = |day: i64| unix_to_timestamp(day * 86_400);
        use showtimes_db::m::ProjectType::{LightNovel, Movies, Series};
        let count = |days: &[i64], count, kind| {
            let items = days.iter().zip(1..);
            let mut items: Vec<_> = items
                .map(|(day, number)| ExternalMediaFetchProgressResult {
                    number,
                    aired_at: Some(at(*day)),
                })
                .collect();
            set_count(&mut items, count, kind);
            let items = items.into_iter().map(|item| (item.number, item.aired_at));
            items.collect::<Vec<_>>()
        };
        assert_eq!(count(&[1, 8, 15], 1, Series), [(1, Some(at(1)))]);
        let expected = [(1, Some(at(1))), (2, Some(at(8))), (3, Some(at(15)))];
        assert_eq!(count(&[1], 3, Series), expected);
        assert_eq!(count(&[1, 8, 15], 3, Series), expected);
        let expected = [(1, Some(at(1))), (2, None)];
        assert_eq!(count(&[1], 2, LightNovel), expected);
        let expected = [(1, Some(at(1))), (2, Some(at(1)))];
        assert_eq!(count(&[1], 2, Movies), expected);
    }

    #[test]
    fn a_sync_keeps_what_someone_chose() {
        let at = |day: i64| unix_to_timestamp(day * 86_400);
        let kind = showtimes_db::m::ProjectType::Series;
        let mut project = Project::new("Show", kind, ulid_serializer::default()).unwrap();
        project.progress.clear();
        for number in 1..=6 {
            project.add_progress_with_number_and_date(number, at(1));
        }
        project.progress[1].schedule_manually(Some(at(2)));
        project.progress[4].schedule_manually(Some(at(5)));
        let started = showtimes_db::m::RoleStatus::new("TL", true).unwrap();
        project.progress[5].statuses = vec![started];

        // The source moved 1 and 2, does not know the date of 3, and has a new 7 but not 4, 5 and 6
        let source = [(1, Some(9)), (2, Some(9)), (3, None), (7, Some(9))];
        let source = source.map(|(number, day)| ExternalMediaFetchProgressResult {
            number,
            aired_at: day.map(at),
        });
        sync_progress(&mut project, &source);

        let dates = project.progress.iter().map(|p| (p.number, p.scheduled_at));
        let expected = [(1, 9), (2, 2), (3, 1), (5, 5), (6, 1), (7, 9)];
        assert_eq!(
            dates.collect::<Vec<_>>(),
            expected.map(|(number, day)| (number, Some(at(day))))
        );
    }

    #[test]
    fn a_sync_keeps_the_parts_of_a_movie() {
        let at = |day: i64| unix_to_timestamp(day * 86_400);
        let sync = |parts: u64, source: u32| {
            let kind = showtimes_db::m::ProjectType::Movies;
            let mut project = Project::new("Movie", kind, ulid_serializer::default()).unwrap();
            project.progress.clear();
            for number in 1..=parts {
                project.add_progress_with_number_and_date(number, at(1));
            }
            let source = (1..=source).map(|number| ExternalMediaFetchProgressResult {
                number,
                aired_at: Some(at(2)),
            });
            sync_progress(&mut project, &source.collect::<Vec<_>>());
            let items = project.progress.iter();
            items.map(|p| p.scheduled_at).collect::<Vec<_>>()
        };
        assert_eq!(sync(1, 3), [Some(at(2))]);
        assert_eq!(sync(3, 1), [Some(at(2)), Some(at(1)), Some(at(1))]);
    }

    #[test]
    fn a_new_project_can_start_on_another_day() {
        let at = |text: &str| text.parse::<jiff::Timestamp>().unwrap();
        let make = |dates: &[Option<&str>]| {
            let items = dates.iter().enumerate().map(|(index, date)| {
                let mut item = ProjectProgress::new(index as u64 + 1, false);
                item.set_scheduled_at(date.map(at));
                item
            });
            items.collect::<Vec<_>>()
        };
        let dates = |items: &[ProjectProgress]| {
            let dates = items.iter().map(|i| (i.scheduled_at, i.scheduled_manually));
            dates.collect::<Vec<_>>()
        };

        // The next day in Japan already
        let known = [
            Some("2026-01-05T15:30:00Z"),
            None,
            Some("2026-01-12T15:30:00Z"),
        ];
        let mut items = make(&known);
        move_start(&mut items, at("2026-01-06T00:00:00Z"));
        assert_eq!(items, make(&known));
        move_start(&mut items, at("2026-01-08T00:00:00Z"));
        assert_eq!(
            dates(&items),
            [
                (Some(at("2026-01-07T15:30:00Z")), true),
                (None, false),
                (Some(at("2026-01-14T15:30:00Z")), true),
            ]
        );

        let mut items = make(&[None]);
        move_start(&mut items, at("2026-01-08T00:00:00Z"));
        assert_eq!(dates(&items), [(Some(at("2026-01-08T00:00:00Z")), true)]);
    }
}
