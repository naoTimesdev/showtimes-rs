use std::{
    collections::VecDeque,
    sync::{Arc, LazyLock},
};

use async_graphql::{CustomValidator, Enum, InputObject, Upload, dataloader::DataLoader};
use jiff::ToSpan;
use showtimes_db::{
    collabs,
    m::{ImageMetadata, Project, ProjectStatus, User, UserKind, UserPrivilege},
    projects,
    sqlx::PgConnection,
};
use showtimes_derive::EnumName;
use showtimes_events::m::{
    CollabRetractedEvent, EventKind, ProjectCreatedEvent, ProjectDeletedEvent,
    ProjectUpdatedDataEvent, ProjectUpdatedEvent,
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
use showtimes_shared::ulid::Ulid;
use tokio::sync::Mutex;

use crate::{
    IntegrationInputGQL, IntegrationValidator, begin, events_by, is_string_set, is_vec_set,
    push_collab_left, server_with_privilege, store_image, store_image_content, update_integrations,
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
    /// Override "episode" count
    ///
    /// The data will be extrapolated automatically
    episode: Option<i32>,
    /// Override start date of the series or project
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

/// The input for roles information
#[derive(InputObject)]
#[graphql(name = "ProjectRoleInputGQL")]
pub struct ProjectRoleInputGQL {
    /// The role key
    #[graphql(validator(custom = "ValidateRole"))]
    key: String,
    /// The role long name
    #[graphql(validator(min_length = 1))]
    name: String,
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
    finished: bool,
}

/// The update information for a progress in the project
///
/// All fields optional except `number`, provide if you
/// want to update it.
///
/// This is only used in `projectUpdate` mutation, if you want to
/// remove or add episode manually use `projectProgressUpdate` mutation
#[derive(InputObject)]
#[graphql(name = "ProjectProgressUpdateInputGQL")]
pub struct ProjectProgressUpdateInputGQL {
    /// The episode number
    number: u64,
    /// Is episode finished or not
    finished: Option<bool>,
    /// The airing/release date of the episode/chapter.
    aired: Option<DateTimeGQL>,
    /// Delay reason, set `unsetDelay` to `true` to remove
    #[graphql(name = "delayReason", validator(min_length = 1))]
    delay_reason: Option<String>,
    /// Unset the delay reason, when set to `true` this will take
    /// precedence over `delayReason`
    #[graphql(name = "unsetDelay")]
    unset_delay: Option<bool>,
    /// The status of each role in the episode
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

impl ProjectProgressUpdateInputGQL {
    /// Check if any field is set
    fn is_any_set(&self) -> bool {
        self.is_any_set_except_status() || is_vec_set(&self.statuses)
    }

    /// Check if any field is set that is not status
    fn is_any_set_except_status(&self) -> bool {
        self.finished.is_some()
            || self.aired.is_some()
            || is_string_set(&self.delay_reason)
            || self.unset_delay.is_some()
    }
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
    /// - When a new episode is found, it will be added to the end of the list
    /// - When an episode is removed, if no progress (or released), it will be removed
    /// - All episode will have their aired date updated
    ///
    /// Default to `false`
    #[graphql(default = false, name = "syncMetadata")]
    sync_metadata: bool,
    /// The progress update for the project
    ///
    /// This will only update the progress, to add or remove episode/chapter, use `projectProgressUpdate` mutation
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

/// The input object for update a project progress count manually.
///
/// When a pre-existing episode is updated, the system will update the episode
/// instead of adding a new one.
///
/// Note: This can make the system out of sync with the external metadata.
#[derive(InputObject)]
#[graphql(name = "ProgressCreateInputGQL")]
pub struct ProgressCreateInputGQL {
    /// The episode title
    number: u64,
    /// Airing date of the progress
    aired: Option<DateTimeGQL>,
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

    let anilist_loader = ctx.data_unchecked::<Arc<Mutex<showtimes_metadata::AnilistProvider>>>();
    let mut anilist = anilist_loader.lock().await;

    let anilist_info = anilist.get_media(id_fetch).await.map_err(|err| {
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

    let ani_title = anilist_info.title.clone();
    let mut rest_titles: VecDeque<String> = VecDeque::new();
    if let Some(romaji_title) = ani_title.romaji {
        rest_titles.push_back(romaji_title);
    }
    if let Some(eng_title) = ani_title.english {
        rest_titles.push_back(eng_title);
    }
    if let Some(native_title) = ani_title.native {
        rest_titles.push_back(native_title);
    }

    // Remove the title from the rest of the titles
    let first_title = rest_titles.pop_front().ok_or_else(|| {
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
    let mut continue_fetch = true;
    let mut current_page = 1;
    while continue_fetch {
        let air_sched = anilist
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
        let resultings: Vec<ExternalMediaFetchProgressResult> = air_sched
            .airing_schedules
            .iter()
            .map(|sched| ExternalMediaFetchProgressResult {
                number: sched.episode as u32,
                aired_at: Some(unix_to_timestamp(sched.airing_at)),
            })
            .collect();

        merged_episodes.extend(resultings);

        if air_sched.page_info.has_next_page {
            continue_fetch = true;
            current_page += 1;
        } else {
            continue_fetch = false;
        }
    }

    let est_episode = match anilist_info.kind {
        showtimes_metadata::m::AnilistMediaType::Anime => {
            let episode_count = anilist_info
                .episodes
                .unwrap_or_else(|| input.episode.unwrap_or(0));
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
            .chapters
            .unwrap_or_else(|| input.episode.unwrap_or(0)),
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

    if merged_episodes.is_empty() && est_episode > 0 {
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
        }
    }

    // Final sort
    merged_episodes.sort_by_key(|a| a.number);

    let media_kind = match anilist_info.format {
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
        title: first_title,
        integrations,
        progress: merged_episodes,
        aliases: rest_titles.into_iter().collect(),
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

    let input_id = &input.id;
    if input_id.starts_with("v") {
        return GQLError::new(
            "VNDB ID must not start with 'v'",
            GQLErrorCode::MetadataVNDBInvalidId,
        )
        .extend(|e| {
            e.set("id", input_id);
            e.set("source", "vndb");
        })
        .into();
    }
    let id_test = input_id.trim_start_matches('v');
    if id_test.parse::<u64>().is_err() {
        return GQLError::new(
            "VNDB ID must have a number only after 'v'",
            GQLErrorCode::MetadataVNDBInvalidId,
        )
        .extend(|e| {
            e.set("id", input_id);
            e.set("source", "vndb");
        })
        .into();
    }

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

    let mut all_titles: Vec<String> = vec![];
    if let Some(main_title) = vndb_info.get_main_title() {
        all_titles.push(main_title);
    }
    if let Some(eng_title) = vndb_info.get_english_title() {
        all_titles.push(eng_title);
    }
    if let Some(original_title) = vndb_info.get_original_title() {
        all_titles.push(original_title.title);
        if let Some(latinized) = original_title.latin {
            all_titles.push(latinized);
        }
    }

    // Deduplicate the titles
    all_titles.dedup();

    // Convert to VecDeque
    let mut all_titles: VecDeque<String> = all_titles.into_iter().collect();

    // Remove the title from the rest of the titles
    let first_title = all_titles.pop_front().ok_or_else(|| {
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
        title: first_title,
        integrations,
        progress: vec![ExternalMediaFetchProgressResult {
            number: 1,
            aired_at,
        }],
        aliases: all_titles.into_iter().collect(),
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

    let mut all_titles: VecDeque<String> = VecDeque::new();

    if let Some(title) = tmdb_info.title.clone() {
        all_titles.push_back(title);
    }
    if let Some(orig_title) = tmdb_info.original_title.clone() {
        all_titles.push_back(orig_title);
    }

    let poster_url = tmdb_info.poster_url();

    // Remove the title from the rest of the titles
    let first_title = all_titles.pop_front().ok_or_else(|| {
        GQLError::new(
            "No title found from metadata".to_string(),
            GQLErrorCode::MetadataError,
        )
        .extend(|e| {
            e.set("id", input_id);
            e.set("source", "vndb");
        })
    })?;

    let aired_at = tmdb_info
        .release_date
        .and_then(|d| fuzzy_yyyy_mm_dd_to_timestamp(&d));

    Ok(ExternalMediaFetchResult {
        title: first_title,
        integrations,
        progress: vec![ExternalMediaFetchProgressResult {
            number: 1,
            aired_at,
        }],
        aliases: all_titles.into_iter().collect(),
        kind: showtimes_db::m::ProjectType::Movies,
        poster_url,
    })
}

fn project_not_found(id: Ulid) -> GQLError {
    GQLError::new("Project not found", GQLErrorCode::ProjectNotFound)
        .extend(|e| e.set("id", id.to_string()))
}

/// Everyone on a project may mark their own role as done, and the QC may release. Nothing else.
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
        progress: Some(episodes),
    } = input
    else {
        return false;
    };
    let has_role = |key: &str| {
        let mut assignees = project.assignees.iter();
        assignees.any(|assignee| assignee.key() == key && assignee.actor() == Some(user))
    };

    episodes.iter().all(|episode| {
        let ProjectProgressUpdateInputGQL {
            number: _,
            finished,
            aired: None,
            delay_reason: None,
            unset_delay: None,
            statuses,
            silent: false,
        } = episode
        else {
            return false;
        };
        let mut statuses = statuses.iter().flatten();
        (finished.is_none() || has_role("QC")) && statuses.all(|status| has_role(&status.role))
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

/// Make the same change to the episodes of a project and the ones it is kept in sync with
async fn change_episodes(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: Ulid,
    change: impl Fn(&mut Project) -> async_graphql::Result<ProjectUpdatedEvent>,
) -> async_graphql::Result<ProjectGQL> {
    load_project(ctx, user, id).await?;

    let mut tx = begin(ctx).await?;
    let mut locked = lock_projects(&mut tx, id).await?;
    refuse_archived(&locked[0])?;

    let mut events = events_by(user);
    for project in &mut locked {
        events.push(EventKind::ProjectUpdated, change(project)?);
        projects::save(&mut tx, project)
            .await
            .db_error(GQLErrorCode::ProjectUpdateError)?;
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
    let metadata = match input.metadata.kind {
        ExternalSearchSource::Anilist => fetch_metadata_via_anilist(ctx, &input.metadata).await?,
        ExternalSearchSource::Vndb => fetch_metadata_via_vndb(ctx, &input.metadata).await?,
        ExternalSearchSource::TMDb => fetch_metadata_via_tmdb(ctx, &input.metadata).await?,
    };

    let all_roles = match &input.roles {
        Some(roles) => {
            let mut roles_list: Vec<showtimes_db::m::Role> = vec![];
            for (idx, role) in roles.iter().enumerate() {
                let role_map = showtimes_db::m::Role::new(role.key.clone(), role.name.clone())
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
                roles_list.push(role_map.with_order(idx as i32));
            }

            roles_list
        }
        None => {
            let proj_kind: showtimes_db::m::ProjectKind = metadata.kind.into();
            proj_kind.default_roles()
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
    let mut all_progress: Vec<showtimes_db::m::EpisodeProgress> = vec![];
    for episode in metadata.progress {
        let mut progress = showtimes_db::m::EpisodeProgress::new_with_roles(
            episode.number as u64,
            false,
            &all_roles,
        );
        progress.set_aired(episode.aired_at);
        all_progress.push(progress);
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
        Some((image, content)) => {
            // A cover without a color is still fine
            let colors = tokio::task::spawn_blocking(move || {
                showtimes_metadata::image::get_dominant_colors(&content)
            })
            .await?;
            (image, colors.ok().and_then(|c| c.first().copied()))
        }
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

    let mut tx = begin(ctx).await?;
    projects::save(&mut tx, &mut project)
        .await
        .db_error(GQLErrorCode::ProjectCreateError)?;
    let mut events = events_by(user);
    events.push(
        EventKind::ProjectCreated,
        ProjectCreatedEvent::from(&project),
    );
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ProjectCreateError)?;

    Ok(ProjectGQL::from(&project))
}

async fn download_cover(url: &str) -> async_graphql::Result<Vec<u8>> {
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
    lock_projects(&mut tx, *id).await?;

    let mut events = events_by(user);
    let syncs = collabs::find_syncs_by_projects(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerSyncRequestFails)?;
    push_collab_left(&mut events, &syncs, |p| p.project == *id);
    let invites = collabs::find_invites_by_projects(&mut *tx, &[*id])
        .await
        .db_error(GQLErrorCode::ServerInviteRequestFails)?;
    for invite in &invites {
        events.push(
            EventKind::CollaborationRetracted,
            CollabRetractedEvent::from(invite),
        );
    }

    projects::delete(&mut tx, &[*id])
        .await
        .db_error(GQLErrorCode::ProjectDeleteError)?;
    events.push(EventKind::ProjectDeleted, ProjectDeletedEvent::new(*id));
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

/// Update a single project
///
/// This will mutate the project in-place so it can be saved later.
fn update_single_project(
    project: &mut showtimes_db::m::Project,
    input: &ProjectUpdateInputGQL,
    metadata: Option<&ExternalMediaFetchResult>,
    loaded_users: &std::collections::HashMap<showtimes_shared::ulid::Ulid, showtimes_db::m::User>,
    poster: Option<&ImageMetadata>,
    is_main: bool,
) -> async_graphql::Result<(
    showtimes_events::m::ProjectUpdatedEvent,
    Vec<showtimes_events::m::ProjectEpisodeUpdatedEvent>,
)> {
    let prj_id = project.id;
    let prj_srv_id = project.creator;

    let mut before_project = showtimes_events::m::ProjectUpdatedDataEvent::default();
    let mut after_project = showtimes_events::m::ProjectUpdatedDataEvent::default();
    if is_main {
        // Update title
        if let Some(title) = &input.title {
            before_project.set_title(&project.title);
            project.title = title.clone();
            after_project.set_title(&project.title);
        }

        // Update aliases
        if let Some(aliases) = &input.aliases {
            before_project.set_aliases(&project.aliases.clone());
            project.aliases = aliases.clone();
            after_project.set_aliases(&project.aliases.clone());
        }

        // Update integrations
        let old_integrations = project.integrations.clone();
        if update_integrations(
            &mut project.integrations,
            input.integrations.as_deref().unwrap_or_default(),
        )? {
            before_project.set_integrations(&old_integrations);
            after_project.set_integrations(&project.integrations);
        }
    }

    // Update roles
    if let Some(roles_update) = &input.roles {
        before_project.set_roles(&project.roles);

        let mut any_role_changes = false;

        for role in roles_update {
            match role.action {
                ProjectRoleUpdateAction::Update => {
                    let find_role = project.roles.iter_mut().find(|r| r.key() == role.role.key);
                    if let Some(role_info) = find_role {
                        role_info.set_name(role.role.name.clone());
                        any_role_changes = true;
                    }
                }
                ProjectRoleUpdateAction::Add => {
                    let new_role =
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
                    let mut ordered_roles = project.roles.clone();
                    ordered_roles.sort_by_key(|a| a.order());
                    let last_order = ordered_roles.last().map(|r| r.order()).unwrap_or(0);
                    project.roles.push(new_role.with_order(last_order + 1));
                    any_role_changes = true;
                }
                ProjectRoleUpdateAction::Remove => {
                    let role_count = project.roles.len();
                    project.roles.retain(|r| r.key() != role.role.key);
                    any_role_changes |= role_count != project.roles.len();
                }
            }
        }

        if any_role_changes {
            project.propagate_roles();
            after_project.set_roles(&project.roles);
        } else {
            before_project.clear_roles();
        }
    }

    // Update assignees
    if let Some(assignees_update) = &input.assignees {
        before_project.set_assignees(&project.assignees);
        let mut any_assignee_changes = false;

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
                any_assignee_changes = true;
            }
        }

        if any_assignee_changes {
            after_project.set_assignees(&project.assignees);
        } else {
            before_project.clear_assignees();
        }
    }

    if let Some(metadata_res) = metadata {
        // Update the metadata
        for episode in &metadata_res.progress {
            let find_episode = project.find_episode_mut(episode.number as u64);
            match find_episode {
                Some(db_ep) => {
                    let mut aired_before =
                        showtimes_events::m::ProjectUpdatedEpisodeDataEvent::updated(
                            episode.number as u64,
                        );
                    if let Some(aired_at) = db_ep.aired {
                        aired_before.set_aired(aired_at.as_second());
                    }
                    before_project.add_progress(aired_before);
                    db_ep.set_aired(episode.aired_at);
                    let mut aired_after =
                        showtimes_events::m::ProjectUpdatedEpisodeDataEvent::updated(
                            episode.number as u64,
                        );
                    if let Some(aired_at) = episode.aired_at {
                        aired_after.set_aired(aired_at.as_second());
                    }
                    after_project.add_progress(aired_after);
                }
                None => match episode.aired_at {
                    Some(aired_at) => {
                        project.add_episode_with_number_and_airing(episode.number as u64, aired_at);
                        let mut ep_events =
                            showtimes_events::m::ProjectUpdatedEpisodeDataEvent::added(
                                episode.number as u64,
                            );
                        ep_events.set_aired(aired_at.as_second());
                        after_project.add_progress(ep_events);
                    }
                    None => {
                        project.add_episode_with_number(episode.number as u64);
                        after_project.add_progress(
                            showtimes_events::m::ProjectUpdatedEpisodeDataEvent::added(
                                episode.number as u64,
                            ),
                        );
                    }
                },
            }
        }

        // Reverse side, check if we need to remove episodes
        let mut to_be_removed: Vec<u64> = vec![];
        for episode in &project.progress {
            if episode.is_progressing() || episode.is_finished() {
                continue;
            }
            let find_episode = metadata_res
                .progress
                .iter()
                .find(|e| (e.number as u64) == episode.number);
            if find_episode.is_none() {
                to_be_removed.push(episode.number);
            }
        }

        for remove_ep in to_be_removed {
            project.remove_episode(remove_ep);
            before_project.add_progress(
                showtimes_events::m::ProjectUpdatedEpisodeDataEvent::removed(remove_ep),
            );
        }
    }

    // Update progress
    let mut progress_event: Vec<showtimes_events::m::ProjectEpisodeUpdatedEvent> = vec![];

    let is_archived = project.status == showtimes_db::m::ProjectStatus::Archived;

    if let Some(progress) = &input.progress {
        for episode in progress {
            if !episode.is_any_set() {
                continue;
            }

            let find_episode = project.find_episode_mut(episode.number);
            if let Some(db_ep) = find_episode {
                let is_archived_silent = !is_main && is_archived;
                let mut ep_event = showtimes_events::m::ProjectEpisodeUpdatedEvent::new(
                    prj_id,
                    db_ep.number,
                    episode.silent || is_archived_silent,
                );

                let mut before_episode =
                    showtimes_events::m::ProjectUpdatedEpisodeDataEvent::updated(db_ep.number);
                let mut after_episode = before_episode.clone();

                if let Some(aired) = &episode.aired {
                    if let Some(original) = db_ep.aired {
                        before_episode.set_aired(original.as_second());
                    }
                    db_ep.set_aired(Some(**aired));
                    after_episode.set_aired(aired.as_second());
                }

                if let Some(true) = episode.unset_delay {
                    if let Some(delay) = &db_ep.delay_reason {
                        before_episode.set_delay_reason(delay);
                    }
                    db_ep.clear_delay_reason();
                } else if let Some(delay) = &episode.delay_reason {
                    if let Some(original) = &db_ep.delay_reason {
                        before_episode.set_delay_reason(original);
                    }
                    db_ep.set_delay_reason(delay);
                    after_episode.set_delay_reason(delay);
                }

                if let Some(finished) = episode.finished {
                    db_ep.set_finished(finished);
                    ep_event.set_finished(finished);
                }

                if let Some(statuses) = &episode.statuses {
                    for status in statuses {
                        let find_status =
                            db_ep.statuses.iter_mut().find(|s| s.key() == status.role);
                        if let Some(status_info) = find_status {
                            ep_event.push_before(status_info);
                            status_info.set_finished(status.finished);
                            ep_event.push_after(status_info);
                        }
                    }
                }

                if ep_event.has_changes() {
                    progress_event.push(ep_event);
                }

                if episode.is_any_set_except_status() {
                    before_project.add_progress(before_episode);
                    after_project.add_progress(after_episode);
                }
            }
        }
    }

    // Update poster
    if let Some(poster) = poster {
        before_project.set_poster_image(&project.poster.image);
        project.poster.image = poster.clone();
        after_project.set_poster_image(&project.poster.image);
    }

    // Update poster color
    if is_main && let Some(poster_color) = input.poster_color {
        project.poster.color = Some(poster_color);
    }

    Ok((
        showtimes_events::m::ProjectUpdatedEvent::new(project.id, before_project, after_project),
        progress_event,
    ))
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

    let mut before = ProjectUpdatedDataEvent::default();
    let mut after = ProjectUpdatedDataEvent::default();
    before.set_status(project.status);
    project.status = status;
    after.set_status(project.status);

    projects::save(&mut tx, &mut project)
        .await
        .db_error(GQLErrorCode::ProjectUpdateError)?;
    let mut events = events_by(user);
    events.push(
        EventKind::ProjectUpdated,
        ProjectUpdatedEvent::new(id, before, after),
    );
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
    let mut loaded_users: std::collections::HashMap<
        showtimes_shared::ulid::Ulid,
        showtimes_db::m::User,
    > = std::collections::HashMap::new();
    if let Some(assignees_update) = &input.assignees {
        let user_ids_keys = assignees_update
            .iter()
            .filter_map(|a| a.id.as_ref().map(|id| **id))
            .collect::<Vec<showtimes_shared::ulid::Ulid>>();
        loaded_users = usr_loader.load_many(user_ids_keys).await?;
    }

    let mut metadata_sync: Option<ExternalMediaFetchResult> = None;

    if input.sync_metadata {
        let find_providers = prj_info
            .integrations
            .iter()
            .find(|i| i.kind().is_provider());
        let first_date = prj_info
            .progress
            .first()
            .and_then(|p| p.aired)
            .map(DateTimeGQL::from);

        if let Some(provider) = find_providers {
            let metadata_res = match provider.kind() {
                showtimes_db::m::IntegrationType::ProviderAnilist => {
                    let in_metadata = ProjectCreateMetadataInputGQL {
                        id: provider.id().to_string(),
                        episode: Some(prj_info.progress.len() as i32),
                        start_date: first_date,
                        kind: ExternalSearchSource::Anilist,
                    };

                    fetch_metadata_via_anilist(ctx, &in_metadata).await?
                }
                showtimes_db::m::IntegrationType::ProviderVndb => {
                    let in_metadata = ProjectCreateMetadataInputGQL {
                        id: provider.id().to_string(),
                        episode: Some(prj_info.progress.len() as i32),
                        start_date: first_date,
                        kind: ExternalSearchSource::Vndb,
                    };

                    fetch_metadata_via_vndb(ctx, &in_metadata).await?
                }
                showtimes_db::m::IntegrationType::ProviderTmdb => {
                    let in_metadata = ProjectCreateMetadataInputGQL {
                        id: provider.id().to_string(),
                        episode: Some(prj_info.progress.len() as i32),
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
        Some(upload) => Some(
            store_image(ctx, upload, prj_info.id, "cover", Some(prj_info.creator))
                .await?
                .0,
        ),
        None => None,
    };

    let mut tx = begin(ctx).await?;
    let mut locked = lock_projects(&mut tx, *id).await?;
    refuse_archived(&locked[0])?;

    let mut events = events_by(user);
    for project in &mut locked {
        let is_main = project.id == *id;
        let (project_event, episode_events) = update_single_project(
            project,
            &input,
            metadata_sync.as_ref(),
            &loaded_users,
            poster.as_ref().filter(|_| is_main),
            is_main,
        )?;
        projects::save(&mut tx, project)
            .await
            .db_error(GQLErrorCode::ProjectUpdateError)?;

        events.push(EventKind::ProjectUpdated, project_event);
        for event in episode_events {
            events.push(EventKind::ProjectEpisodes, event);
        }
    }
    events
        .commit(tx)
        .await
        .db_error(GQLErrorCode::ProjectUpdateError)?;

    Ok(ProjectGQL::from(&locked[0]))
}

fn add_next_episodes(
    project: &mut showtimes_db::m::Project,
    count: u64,
) -> async_graphql::Result<ProjectUpdatedEvent> {
    // Add episodes from the last episode
    let mut sorted_episodes = project.progress.clone();
    sorted_episodes.sort();
    let last_episode = sorted_episodes.last().ok_or_else(|| {
        GQLError::new(
            "Project has no episodes",
            GQLErrorCode::ProjectEmptyEpisodes,
        )
        .extend(|e| e.set("id", project.id.to_string()))
    })?;
    let last_air_date = last_episode.aired;
    let new_episodes = ((last_episode.number + 1)..=(last_episode.number + count))
        .enumerate()
        .map(|(idx, n)| {
            let next_air_date = last_air_date
                .map(|d| d.to_zoned_datetime(JST_TZ.clone()))
                .map(|d| {
                    let week = (idx as i64) + 1;
                    d.saturating_add(week.weeks()).timestamp()
                });

            let mut ep = showtimes_db::m::EpisodeProgress::new_with_roles(n, false, &project.roles);
            ep.set_aired(next_air_date);
            ep
        })
        .collect::<Vec<showtimes_db::m::EpisodeProgress>>();

    let episode_events: Vec<showtimes_events::m::ProjectUpdatedEpisodeDataEvent> = new_episodes
        .iter()
        .map(|episode| {
            let mut event =
                showtimes_events::m::ProjectUpdatedEpisodeDataEvent::added(episode.number);
            if let Some(aired) = episode.aired {
                event.set_aired(aired.as_second());
            }

            event
        })
        .collect();

    // Extend, sort, then replace
    sorted_episodes.extend(new_episodes);
    sorted_episodes.sort();
    project.progress = sorted_episodes;

    let before_project = showtimes_events::m::ProjectUpdatedDataEvent::default();
    let mut after_project = showtimes_events::m::ProjectUpdatedDataEvent::default();

    after_project.set_progress(&episode_events);

    Ok(ProjectUpdatedEvent::new(
        project.id,
        before_project,
        after_project,
    ))
}

pub async fn mutate_projects_episode_add_auto(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    count: u64,
) -> async_graphql::Result<ProjectGQL> {
    change_episodes(ctx, user, *id, |project| add_next_episodes(project, count)).await
}

fn add_episodes(
    project: &mut showtimes_db::m::Project,
    episodes: &[ProgressCreateInputGQL],
) -> showtimes_events::m::ProjectUpdatedEvent {
    let mut before_project = showtimes_events::m::ProjectUpdatedDataEvent::default();
    let mut after_project = showtimes_events::m::ProjectUpdatedDataEvent::default();

    // Add episodes
    for episode in episodes {
        let exist_mut = project.find_episode_mut(episode.number);
        if let Some(repl_mut) = exist_mut {
            let mut aired_before =
                showtimes_events::m::ProjectUpdatedEpisodeDataEvent::updated(repl_mut.number);
            let mut aired_after = aired_before.clone();
            if let Some(aired_at) = repl_mut.aired {
                aired_before.set_aired(aired_at.as_second());
            }
            if let Some(aired) = &episode.aired {
                repl_mut.set_aired(Some(**aired));
            }
            if let Some(aired_at) = repl_mut.aired {
                aired_after.set_aired(aired_at.as_second());
            }
            before_project.add_progress(aired_before);
            after_project.add_progress(aired_after);
        } else {
            match &episode.aired {
                Some(aired) => {
                    project.add_episode_with_number_and_airing(episode.number, **aired);
                    let mut ep_events =
                        showtimes_events::m::ProjectUpdatedEpisodeDataEvent::added(episode.number);
                    ep_events.set_aired(aired.as_second());
                    after_project.add_progress(ep_events);
                }
                None => {
                    project.add_episode_with_number(episode.number);
                    after_project.add_progress(
                        showtimes_events::m::ProjectUpdatedEpisodeDataEvent::added(episode.number),
                    );
                }
            }
        }
    }

    // Sort the episodes
    project.sort_progress();

    showtimes_events::m::ProjectUpdatedEvent::new(project.id, before_project, after_project)
}

pub async fn mutate_projects_episode_add_manual(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    episodes: &[ProgressCreateInputGQL],
) -> async_graphql::Result<ProjectGQL> {
    change_episodes(ctx, user, *id, |project| {
        Ok(add_episodes(project, episodes))
    })
    .await
}

fn remove_episodes(
    project: &mut showtimes_db::m::Project,
    episodes: &[u64],
) -> showtimes_events::m::ProjectUpdatedEvent {
    let mut to_be_removed: Vec<u64> = vec![];
    let mut before_project = showtimes_events::m::ProjectUpdatedDataEvent::default();

    for episode in episodes {
        let find_episode = project.find_episode(*episode);
        if find_episode.is_some() {
            to_be_removed.push(*episode);
            before_project.add_progress(
                showtimes_events::m::ProjectUpdatedEpisodeDataEvent::removed(*episode),
            );
        }
    }

    // Remove episodes marked
    project
        .progress
        .retain(|ep| !to_be_removed.contains(&ep.number));

    // Sort the episodes
    project.sort_progress();

    let after_project = showtimes_events::m::ProjectUpdatedDataEvent::default();

    showtimes_events::m::ProjectUpdatedEvent::new(project.id, before_project, after_project)
}

pub async fn mutate_projects_episode_remove(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: UlidGQL,
    episodes: &[u64],
) -> async_graphql::Result<ProjectGQL> {
    change_episodes(ctx, user, *id, |project| {
        Ok(remove_episodes(project, episodes))
    })
    .await
}
