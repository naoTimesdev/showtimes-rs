//! A project models list

use async_graphql::{ComplexObject, Enum, Object, SimpleObject, dataloader::DataLoader};
use errors::GQLError;
use showtimes_db::{
    DatabaseShared,
    projects::{ItemFilter, ProjectFilter, ProjectTodo, list_items},
};
use showtimes_derive::EnumName;
use showtimes_gql_common::data_loader::{
    ProjectDataLoader, ServerDataLoader, ServerSyncIds, ServerSyncLoader, UserDataLoader,
};
use showtimes_gql_common::*;

use super::{
    collaborations::{CollaborationSyncGQL, CollaborationSyncRequester},
    servers::ServerGQL,
    users::UserGQL,
};

/// Enum to hold project types or kinds.
#[derive(Enum, Debug, Copy, Clone, Eq, PartialEq, PartialOrd, Ord)]
#[graphql(
    name = "ProjectTypeGQL",
    remote = "showtimes_db::m::ProjectType",
    rename_items = "SCREAMING_SNAKE_CASE"
)]
pub enum ProjectTypeGQL {
    /// The project is a movie.
    Movies,
    /// The project is a series, this is the default.
    Series,
    /// Oneshots of a series.
    #[graphql(name = "OVA")]
    OVAs,
    /// The project is a standard literature books.
    Books,
    /// The project is a manga.
    Manga,
    /// The project is a light novel.
    LightNovel,
    /// The project is a standard games.
    Games,
    /// The project is a visual novel.
    VisualNovel,
    /// The project is an unknown type.
    Unknown,
}

/// Enum to hold project status.
#[derive(Enum, Debug, Copy, Clone, Eq, PartialEq, PartialOrd, Ord, EnumName)]
#[graphql(
    name = "ProjectStatusGQL",
    remote = "showtimes_db::m::ProjectStatus",
    rename_items = "SCREAMING_SNAKE_CASE"
)]
pub enum ProjectStatusGQL {
    /// The project is currently ongoing or active.
    ///
    /// User can do any changes in the project.
    Active,
    /// The project is currently paused or in hiatus.
    ///
    /// User can do any changes in the project.
    /// This will give better user experience, when project is stalled.
    Paused,
    /// The current project is dropped or archived.
    ///
    /// Determining archive or dropped status:
    /// - When all items in the project are finished and released, the project is archived.
    /// - Otherwise, the project is dropped.
    ///
    /// User can't do any changes in the project.
    Archived,
}

/// What still has to be done for the current episode of a project, the first one that is not released
#[derive(Enum, Debug, Copy, Clone, Eq, PartialEq)]
#[graphql(name = "ProjectTodoGQL")]
pub enum ProjectTodoGQL {
    /// You have a role in it that is not done
    Mine,
    /// Every role is done, so it can be released
    Release,
    /// It was scheduled more than 3 days ago, nothing in the project changed for 2 weeks, or there
    /// is a role that nobody does
    Stuck,
}

impl ProjectTodoGQL {
    /// The same for the database, when `user` asks
    pub fn into_filter(self, user: showtimes_shared::ulid::Ulid) -> ProjectTodo {
        match self {
            Self::Mine => ProjectTodo::By(user),
            Self::Release => ProjectTodo::Release,
            Self::Stuck => ProjectTodo::Stuck,
        }
    }
}

/// Status of the active release-time prediction model
#[derive(SimpleObject, Clone)]
#[graphql(name = "PredictorInfoGQL", rename_fields = "camelCase")]
pub struct PredictorInfoGQL {
    /// Whether a model file is currently loaded
    pub loaded: bool,
    /// Number of training release samples in the active model
    pub sample_count: u32,
    /// Number of projects represented in the active model
    pub project_count: u32,
}

/// Predicted release time range for an unreleased progress item
#[derive(SimpleObject, Clone)]
#[graphql(name = "ReleasePredictionGQL", rename_fields = "camelCase")]
pub struct ReleasePredictionGQL {
    /// Optimistic predicted release time (25th percentile)
    pub p25: DateTimeGQL,
    /// Median predicted release time (50th percentile)
    pub p50: DateTimeGQL,
    /// Conservative predicted release time (80th percentile)
    pub p80: DateTimeGQL,
    /// Estimate scope that backed this prediction (`project`, `server`, `kind`, or `global`)
    pub source: String,
}

/// Estimated time a single role usually takes (in hours)
#[derive(SimpleObject, Clone)]
#[graphql(name = "RoleDurationEstimateGQL", rename_fields = "camelCase")]
pub struct RoleDurationEstimateGQL {
    /// Median duration in hours
    pub p50_hours: f64,
    /// Conservative duration in hours (80th percentile)
    pub p80_hours: f64,
    /// Estimate scope that backed this estimate (`project`, `server`, `kind`, `global`, or `fallback`)
    pub source: String,
}

/// The project poster information
#[derive(SimpleObject)]
#[graphql(name = "PosterGQL")]
pub struct PosterGQL {
    /// The poster metadata information
    image: ImageMetadataGQL,
    /// The int32 color value of the poster
    color: Option<u32>,
}

/// A custom localized name for a role
#[derive(SimpleObject, Clone)]
#[graphql(name = "RoleTranslationGQL")]
pub struct RoleTranslationGQL {
    /// Locale tag (e.g. `"id"`, `"en"`, `"ja-JP"`)
    locale: String,
    /// Localized role name
    name: String,
}

impl RoleTranslationGQL {
    /// The name of a role in this language
    pub fn new(locale: String, name: String) -> Self {
        Self { locale, name }
    }
}

/// The role information on the project
#[derive(SimpleObject, Clone)]
#[graphql(name = "RoleGQL", complex)]
pub struct RoleGQL {
    /// The order of the role, used for sorting
    order: i32,
    /// The role kind, this is always uppercased
    key: String,
    /// The role default name
    name: String,
    /// Custom per-locale names stored for this role
    translations: Vec<RoleTranslationGQL>,
}

#[ComplexObject]
impl RoleGQL {
    /// Role name for `locale`, falling back to primary subtag and then the default `name`
    #[graphql(name = "localizedName")]
    async fn localized_name(&self, locale: Option<String>) -> String {
        let Some(locale) = locale.as_deref() else {
            return self.name.clone();
        };
        if let Some(exact) = self.translations.iter().find(|t| t.locale == locale) {
            return exact.name.clone();
        }
        let lower = locale.to_ascii_lowercase();
        if let Some(found) = self
            .translations
            .iter()
            .find(|t| t.locale.to_ascii_lowercase() == lower)
        {
            return found.name.clone();
        }
        let primary = lower.split(['-', '_']).next().unwrap_or(&lower);
        if let Some(found) = self.translations.iter().find(|t| {
            t.locale
                .to_ascii_lowercase()
                .split(['-', '_'])
                .next()
                .is_some_and(|p| p == primary)
        }) {
            return found.name.clone();
        }
        self.name.clone()
    }
}

impl PartialEq for RoleGQL {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for RoleGQL {}

impl PartialOrd for RoleGQL {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RoleGQL {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order.cmp(&other.order)
    }
}

/// The status of a progress item for a role on the project
#[derive(SimpleObject, Clone)]
#[graphql(name = "RoleStatusGQL", complex)]
pub struct RoleStatusGQL {
    /// The role information
    role: RoleGQL,
    /// The status of the role
    finished: bool,
    #[graphql(skip)]
    substitute_id: Option<showtimes_shared::ulid::Ulid>,
}

#[ComplexObject]
impl RoleStatusGQL {
    /// Someone else who does it only in this item, `null` if it is who has the role in the project
    async fn substitute(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<UserGQL>> {
        load_staff(ctx, self.substitute_id).await
    }
}

async fn load_staff(
    ctx: &async_graphql::Context<'_>,
    id: Option<showtimes_shared::ulid::Ulid>,
) -> async_graphql::Result<Option<UserGQL>> {
    let Some(id) = id else { return Ok(None) };
    let loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();
    let user = loader.load_one(id).await?;
    Ok(user.map(|user| UserGQL::from(user).with_disable_server_fetch()))
}

impl RoleStatusGQL {
    fn with_role(role: &showtimes_db::m::Role, status: &showtimes_db::m::RoleStatus) -> Self {
        RoleStatusGQL {
            role: role.into(),
            finished: status.finished(),
            substitute_id: status.substitute,
        }
    }
}

/// The assignee or someone who is assigned to a role
///
/// This is mapped to a user in the system.
pub struct RoleAssigneeGQL {
    /// The role information
    role: RoleGQL,
    /// The user ID
    user: Option<showtimes_shared::ulid::Ulid>,
}

#[Object(name = "RoleAssigneeGQL")]
impl RoleAssigneeGQL {
    /// The role information
    async fn role(&self) -> RoleGQL {
        self.role.clone()
    }

    /// The user information, this can be `None` if user not assigned.
    ///
    /// This will also silently return `None` if the user is not found.
    async fn user(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<UserGQL>> {
        load_staff(ctx, self.user).await
    }
}

/// A progress item in a project (episode, chapter, volume, movie, patch, ...)
#[derive(SimpleObject, Clone)]
#[graphql(name = "ProjectProgressGQL", rename_fields = "camelCase")]
pub struct ProjectProgressGQL {
    /// The item number.
    ///
    /// For a single-release project like a Movie, VN, Game, or OVA, this might be a single item.
    number: u64,
    /// Is the progress item finished or released.
    finished: bool,
    /// The scheduled release/airing date of the item.
    scheduled_at: Option<DateTimeGQL>,
    /// Someone chose the date, so `syncMetadata` does not change it.
    scheduled_manually: bool,
    /// The list of roles and their status for the item.
    statuses: Vec<RoleStatusGQL>,
    /// The delay reason for this item.
    delay_reason: Option<String>,
    /// Another name for the item, shown by its number if there is none.
    title: Option<String>,
    /// Where the release can be found.
    release_url: Option<String>,
}

/// A progress item together with its project
#[derive(SimpleObject)]
#[graphql(name = "ProjectItemGQL")]
pub struct ProjectItemGQL {
    /// The project that it belongs to
    project: ProjectGQL,
    /// The item
    progress: ProjectProgressGQL,
}

/// Progress items of many projects
#[derive(SimpleObject)]
#[graphql(name = "ProjectItemsGQL")]
pub struct ProjectItemsGQL {
    /// The oldest first, and those without a date last
    nodes: Vec<ProjectItemGQL>,
    /// How many there are, also more than the limit
    total: u64,
}

impl ProjectItemsGQL {
    /// Query items, `projects` must already limit this to what the user may see
    pub async fn query(
        ctx: &async_graphql::Context<'_>,
        projects: &ProjectFilter,
        items: &ItemFilter,
        limit: u32,
    ) -> async_graphql::Result<Self> {
        let db = ctx.data_unchecked::<DatabaseShared>();
        let (found, total) = list_items(db, projects, items, limit)
            .await
            .db_error(GQLErrorCode::ProjectRequestFails)?;
        let loader = ctx.data_unchecked::<DataLoader<ProjectDataLoader>>();
        let projects = loader.load_many(found.iter().map(|(id, _)| *id)).await?;

        let mut nodes = Vec::with_capacity(found.len());
        for (id, number) in found {
            // One that was deleted just now is left out
            let Some(project) = projects.get(&id) else {
                continue;
            };
            let Some(item) = project.find_progress(number) else {
                continue;
            };
            nodes.push(ProjectItemGQL {
                project: ProjectGQL::from(project),
                progress: ProjectProgressGQL::from_db(item.clone(), project.roles.clone())?,
            });
        }
        Ok(Self { nodes, total })
    }
}

/// The project information
pub struct ProjectGQL {
    id: showtimes_shared::ulid::Ulid,
    title: String,
    poster: showtimes_db::m::Poster,
    roles: Vec<showtimes_db::m::Role>,
    progress: Vec<showtimes_db::m::ProjectProgress>,
    assignees: Vec<showtimes_db::m::RoleAssignee>,
    integrations: Vec<showtimes_db::m::IntegrationId>,
    creator: showtimes_shared::ulid::Ulid,
    kind: showtimes_db::m::ProjectType,
    status: showtimes_db::m::ProjectStatus,
    aliases: Vec<String>,
    created: jiff::Timestamp,
    updated: jiff::Timestamp,
    disable_server_fetch: bool,
    disable_collaboration_fetch: bool,
}

#[Object(name = "ProjectGQL")]
impl ProjectGQL {
    /// The project ID
    async fn id(&self) -> UlidGQL {
        self.id.into()
    }

    /// The project title
    async fn title(&self) -> String {
        self.title.clone()
    }

    /// The project poster
    async fn poster(&self) -> PosterGQL {
        self.poster.clone().into()
    }

    /// The project progress, this can fails if the roles are not found
    async fn progress(
        &self,
        #[graphql(
            name = "limitLatest",
            desc = "Get X latest progress items to be returned. If not provided all will be returned.",
            validator(minimum = 1, maximum = 10)
        )]
        limit_latest: Option<u32>,
        #[graphql(
            name = "returnLast",
            desc = "Always return the last item when there is no progress left. Used in combination with `limitLatest`.",
            default = true
        )]
        return_last: bool,
    ) -> async_graphql::Result<Vec<ProjectProgressGQL>> {
        let mut progress = vec![];

        for p in &self.progress {
            progress.push(ProjectProgressGQL::from_db(p.clone(), self.roles.clone())?);
        }

        progress.sort_by_key(|a| a.number);

        let actual_progress: Vec<ProjectProgressGQL> = if let Some(limit) = limit_latest {
            // Shift amount to the right
            let unreleased_idx = progress.iter().position(|p| !p.finished);
            let last_progress = progress.last();

            match unreleased_idx {
                Some(idx) => {
                    let end_idx = idx + limit as usize;
                    let end_idx = end_idx.min(progress.len());
                    let results = progress[idx..end_idx].to_vec();

                    if return_last && results.is_empty() {
                        // Return the last one
                        if let Some(progress) = last_progress {
                            vec![progress.clone()]
                        } else {
                            vec![]
                        }
                    } else {
                        results
                    }
                }
                None => {
                    if return_last {
                        // Return the last one
                        if let Some(progress) = last_progress {
                            vec![progress.clone()]
                        } else {
                            vec![]
                        }
                    } else {
                        vec![]
                    }
                }
            }
        } else {
            progress
        };

        Ok(actual_progress)
    }

    /// Every part of a movie that has 2 to 20 of them, these are worked on at the same time.
    ///
    /// For everything else this is `null`, see `progress`.
    async fn parts(&self) -> async_graphql::Result<Option<Vec<ProjectProgressGQL>>> {
        let is_movie = matches!(self.kind, showtimes_db::m::ProjectType::Movies);
        if !is_movie || !(2..=20).contains(&self.progress.len()) {
            return Ok(None);
        }
        let mut parts = self
            .progress
            .iter()
            .map(|p| ProjectProgressGQL::from_db(p.clone(), self.roles.clone()))
            .collect::<async_graphql::Result<Vec<_>>>()?;
        parts.sort_by_key(|part| part.number);
        Ok(Some(parts))
    }

    /// The project assignees or people that are working on it
    async fn assignees(&self) -> async_graphql::Result<Vec<RoleAssigneeGQL>> {
        let mut assignees = vec![];

        for assignee in &self.assignees {
            let role = get_role(&self.roles, assignee.key())?;
            assignees.push(RoleAssigneeGQL {
                role: role.into(),
                user: assignee.actor(),
            });
        }

        assignees.sort_by(|a, b| a.role.cmp(&b.role));

        Ok(assignees)
    }

    /// The project integrations information.
    ///
    /// Can be used to link to other services like Discord or FansubDB.
    async fn integrations(&self) -> Vec<IntegrationIdGQL> {
        self.integrations.iter().map(|i| i.into()).collect()
    }

    /// The project title aliases.
    ///
    /// This can be used for searching or displaying other names for the project.
    async fn aliases(&self) -> &[String] {
        &self.aliases
    }

    /// The project creator or the server that created the project.
    ///
    /// If the server is not found, this will throw an error.
    async fn creator(&self, ctx: &async_graphql::Context<'_>) -> async_graphql::Result<ServerGQL> {
        if self.disable_server_fetch {
            return GQLError::new(
                "Server fetch from this context is disabled to avoid looping",
                GQLErrorCode::ServerFetchDisabled,
            )
            .extend(|e| {
                e.set("id", self.id.to_string());
                e.set("server_id", self.creator.to_string());
                e.set("root", "project");
            })
            .into();
        }

        let loader = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();

        let server = loader.load_one(self.creator).await?.ok_or_else(|| {
            GQLError::new("Server not found", GQLErrorCode::ServerNotFound).extend(|e| {
                e.set("id", self.creator.to_string());
                e.set("project_id", self.id.to_string());
                e.set("root", "project");
            })
        })?;

        let map_server: ServerGQL = server.into();
        Ok(map_server.with_projects_disabled())
    }

    /// The project first scheduled date, taken from the first progress item.
    #[graphql(name = "startTime")]
    async fn start_time(&self) -> Option<DateTimeGQL> {
        let mut sorted_progress = self.progress.clone();
        sorted_progress.sort_by_key(|a| a.number);

        sorted_progress
            .first()
            .and_then(|p| p.scheduled_at.map(|d| d.into()))
    }

    /// The project total progress item count.
    async fn count(&self) -> u64 {
        self.progress.len() as u64
    }

    /// The project kind or type.
    async fn kind(&self) -> ProjectTypeGQL {
        self.kind.into()
    }

    /// The project status
    async fn status(&self) -> ProjectStatusGQL {
        self.status.into()
    }

    /// The project collaboration information
    async fn collaboration(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<CollaborationSyncGQL>> {
        if self.disable_collaboration_fetch {
            return Err(
                "Collaboration fetch from this context is disabled to avoid looping".into(),
            );
        }

        let loader = ctx.data_unchecked::<DataLoader<ServerSyncLoader>>();

        let res = loader
            .load_one(ServerSyncIds::new(self.creator, self.id))
            .await?;

        match res {
            Some(sync) => {
                let mapped = CollaborationSyncGQL::new(
                    &sync,
                    CollaborationSyncRequester::new(self.creator, self.id),
                );
                Ok(Some(mapped))
            }
            None => Ok(None),
        }
    }

    /// Predicted release time range for an unreleased progress item
    ///
    /// Returns `null` when no prediction model is configured, the item is already released,
    /// the item has no scheduled time, or a single-entry project lacks kind/server history.
    #[graphql(name = "predictedRelease")]
    async fn predicted_release(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "Progress item number (defaults to the first unreleased item)")]
        number: Option<u64>,
    ) -> async_graphql::Result<Option<ReleasePredictionGQL>> {
        let Some(model) = ctx
            .data_opt::<showtimes_predictor::SharedPredictor>()
            .and_then(|h| h.get())
        else {
            return Ok(None);
        };

        let mut sorted: Vec<&showtimes_db::m::ProjectProgress> = self.progress.iter().collect();
        sorted.sort_by_key(|p| p.number);
        let item = match number {
            Some(num) => sorted.iter().copied().find(|p| p.number == num),
            None => sorted.iter().copied().find(|p| !p.finished),
        };
        let Some(item) = item.filter(|p| !p.finished) else {
            return Ok(None);
        };
        let Some(scheduled_at) = item.scheduled_at else {
            return Ok(None);
        };

        let project_id = self.id.to_string();
        let server_id = self.creator.to_string();
        let kind = project_type_key(self.kind);

        let remaining: Vec<(&str, Option<String>)> = item
            .statuses
            .iter()
            .filter(|s| !s.finished())
            .map(|s| {
                let mut assignees = self.assignees.iter();
                let assignee = assignees.find(|a| a.key() == s.key());
                let user = s.substitute.or_else(|| assignee?.actor());
                (s.key(), user.map(|id| id.to_string()))
            })
            .collect();
        let remaining_roles: Vec<(&str, Option<&str>)> = remaining
            .iter()
            .map(|(key, user)| (*key, user.as_deref()))
            .collect();
        let total_roles = item.statuses.len().max(1);
        let remaining_ratio = remaining_roles.len() as f64 / total_roles as f64;

        let is_collab = if let Ok(loader) = ctx.data::<DataLoader<ServerSyncLoader>>() {
            loader
                .load_one(ServerSyncIds::new(self.creator, self.id))
                .await?
                .is_some()
        } else {
            false
        };

        let now = jiff::Timestamp::now();
        let elapsed_hours = ((now.as_second() - scheduled_at.as_second()).max(0) as f64) / 3600.0;
        let dt = jiff::tz::TimeZone::UTC.to_datetime(scheduled_at);

        let (prev_lag_hours, prev_med_3_hours, time_since_last_role_h, server_workload) =
            if let Some(db) = ctx.data_opt::<showtimes_db::DatabaseShared>() {
                load_live_prediction_features(db, self.id, self.creator, item.number).await
            } else {
                (None, None, None, 1.0)
            };

        let pred = model.predict_release_lag(&showtimes_predictor::ReleaseFeatures {
            project_id: &project_id,
            server_id: &server_id,
            project_kind: kind,
            prev_lag_hours,
            prev_med_3_hours,
            remaining_ratio,
            time_since_last_role_h,
            has_delay_reason: item.delay_reason.is_some(),
            server_workload,
            is_collab,
            number: item.number,
            scheduled_dow: dt.weekday().to_monday_zero_offset() as u8,
            scheduled_hour: dt.hour() as u8,
            scheduled_month: dt.month() as u8,
            scheduled_day: dt.day() as u8,
            elapsed_hours,
            remaining_roles: &remaining_roles,
        });

        if self.progress.len() <= 1 && pred.source == "global" {
            return Ok(None);
        }

        let add_hours = |h: f64| {
            let secs = (h * 3600.0).round() as i64;
            let ts = scheduled_at
                .checked_add(jiff::SignedDuration::from_secs(secs))
                .unwrap_or(scheduled_at);
            DateTimeGQL::from(ts)
        };
        Ok(Some(ReleasePredictionGQL {
            p25: add_hours(pred.p25_hours),
            p50: add_hours(pred.p50_hours),
            p80: add_hours(pred.p80_hours),
            source: pred.source.to_string(),
        }))
    }

    /// Estimated time a single role on this project usually takes
    ///
    /// Returns `null` when no prediction model is configured or the role is not on this project.
    #[graphql(name = "estimatedRoleDuration")]
    async fn estimated_role_duration(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "Role key (e.g. `TL`, `TLC`, `QC`)")] role: String,
    ) -> Option<RoleDurationEstimateGQL> {
        let model = ctx
            .data_opt::<showtimes_predictor::SharedPredictor>()
            .and_then(|h| h.get())?;
        let key = role.trim().to_ascii_uppercase();
        if !self
            .roles
            .iter()
            .any(|r| r.key().eq_ignore_ascii_case(&key))
        {
            return None;
        }
        let user_id = self
            .assignees
            .iter()
            .find(|a| a.key().eq_ignore_ascii_case(&key))
            .and_then(|a| a.actor())
            .map(|id| id.to_string());
        let est = model.predict_role_duration(
            &key,
            &self.id.to_string(),
            &self.creator.to_string(),
            project_type_key(self.kind),
            user_id.as_deref(),
        );
        Some(RoleDurationEstimateGQL {
            p50_hours: est.p50_hours,
            p80_hours: est.p80_hours,
            source: est.source.to_string(),
        })
    }

    /// The project creation date
    async fn created(&self) -> DateTimeGQL {
        self.created.into()
    }

    /// The project last update date
    async fn updated(&self) -> DateTimeGQL {
        self.updated.into()
    }
}

impl From<showtimes_db::m::Role> for RoleGQL {
    fn from(role: showtimes_db::m::Role) -> Self {
        RoleGQL {
            order: role.order(),
            key: role.key().to_uppercase(),
            name: role.name().to_string(),
            translations: role
                .translations()
                .iter()
                .map(|(locale, name)| RoleTranslationGQL {
                    locale: locale.clone(),
                    name: name.clone(),
                })
                .collect(),
        }
    }
}

impl ProjectProgressGQL {
    fn from_db(
        progress: showtimes_db::m::ProjectProgress,
        roles: Vec<showtimes_db::m::Role>,
    ) -> async_graphql::Result<Self> {
        let mut statuses = vec![];

        // XXX: We need to do this manually because we need to propagate the error.
        // XXX: Since `.try_collect()` is still nightly only :pensive:
        for status in &progress.statuses {
            let role = get_role(&roles, status.key())?;
            statuses.push(RoleStatusGQL::with_role(role, status));
        }

        statuses.sort_by(|a, b| a.role.cmp(&b.role));

        Ok(ProjectProgressGQL {
            number: progress.number,
            finished: progress.finished,
            scheduled_at: progress.scheduled_at.map(|d| d.into()),
            scheduled_manually: progress.scheduled_manually,
            delay_reason: progress.delay_reason.clone(),
            title: progress.title.clone(),
            release_url: progress.release_url.clone(),
            statuses,
        })
    }
}

impl From<&showtimes_db::m::Role> for RoleGQL {
    fn from(role: &showtimes_db::m::Role) -> Self {
        RoleGQL {
            order: role.order(),
            key: role.key().to_uppercase(),
            name: role.name().to_string(),
            translations: role
                .translations()
                .iter()
                .map(|(locale, name)| RoleTranslationGQL {
                    locale: locale.clone(),
                    name: name.clone(),
                })
                .collect(),
        }
    }
}

impl From<showtimes_db::m::Poster> for PosterGQL {
    fn from(poster: showtimes_db::m::Poster) -> Self {
        PosterGQL {
            image: poster.image.into(),
            color: poster.color,
        }
    }
}

impl From<&showtimes_db::m::Poster> for PosterGQL {
    fn from(poster: &showtimes_db::m::Poster) -> Self {
        PosterGQL {
            image: poster.image.clone().into(),
            color: poster.color,
        }
    }
}

impl From<showtimes_db::m::Project> for ProjectGQL {
    fn from(project: showtimes_db::m::Project) -> Self {
        ProjectGQL {
            id: project.id,
            title: project.title,
            poster: project.poster,
            roles: project.roles,
            progress: project.progress,
            assignees: project.assignees,
            integrations: project.integrations,
            aliases: project.aliases,
            creator: project.creator,
            kind: project.kind,
            status: project.status,
            created: project.created,
            updated: project.updated,
            disable_server_fetch: false,
            disable_collaboration_fetch: false,
        }
    }
}

impl From<&showtimes_db::m::Project> for ProjectGQL {
    fn from(project: &showtimes_db::m::Project) -> Self {
        ProjectGQL {
            id: project.id,
            title: project.title.clone(),
            poster: project.poster.clone(),
            roles: project.roles.clone(),
            progress: project.progress.clone(),
            assignees: project.assignees.clone(),
            integrations: project.integrations.clone(),
            aliases: project.aliases.clone(),
            creator: project.creator,
            kind: project.kind,
            status: project.status,
            created: project.created,
            updated: project.updated,
            disable_server_fetch: false,
            disable_collaboration_fetch: false,
        }
    }
}

impl ProjectGQL {
    /// Disable server fetch
    pub fn with_disable_server_fetch(mut self) -> Self {
        self.disable_server_fetch = true;
        self
    }

    /// Disable project collaboration fetch
    pub fn with_disable_collaboration_fetch(mut self) -> Self {
        self.disable_collaboration_fetch = true;
        self
    }
}

async fn load_live_prediction_features(
    db: &showtimes_db::DatabaseShared,
    project_id: showtimes_shared::ulid::Ulid,
    server_id: showtimes_shared::ulid::Ulid,
    number: u64,
) -> (Option<f64>, Option<f64>, Option<f64>, f64) {
    let project_uuid = showtimes_shared::ulid_to_uuid(project_id);
    let server_uuid = showtimes_shared::ulid_to_uuid(server_id);
    let num_i64 = number.min(i64::MAX as u64) as i64;

    let recent_lags: Vec<f64> = showtimes_db::sqlx::query_scalar(
        "SELECT extract(epoch FROM (e.timestamp - (e.data->>'scheduled_at')::timestamptz))::double precision / 3600.0
        FROM events e
        WHERE e.kind = 'project_changed'
          AND e.change_type = 'progress_release_changed'
          AND e.project_id = $1
          AND (e.data->>'released')::boolean IS TRUE
          AND e.data->>'scheduled_at' IS NOT NULL
          AND (e.data->>'number')::bigint < $2
        ORDER BY e.timestamp DESC
        LIMIT 3",
    )
    .bind(project_uuid)
    .bind(num_i64)
    .fetch_all(db)
    .await
    .unwrap_or_default();

    let valid_lags: Vec<f64> = recent_lags
        .into_iter()
        .filter(|v| v.is_finite() && (0.0..=24.0 * 30.0).contains(v))
        .collect();
    let prev_lag_hours = valid_lags.first().copied();
    let prev_med_3_hours = if valid_lags.is_empty() {
        None
    } else {
        let mut sorted = valid_lags;
        sorted.sort_by(f64::total_cmp);
        let mid = sorted.len() / 2;
        Some(if sorted.len().is_multiple_of(2) {
            0.5 * (sorted[mid - 1] + sorted[mid])
        } else {
            sorted[mid]
        })
    };

    let time_since_last_role_h: Option<f64> = showtimes_db::sqlx::query_scalar(
        "SELECT extract(epoch FROM (now() - max(e.timestamp)))::double precision / 3600.0
        FROM events e
        WHERE e.kind = 'project_changed'
          AND e.change_type = 'progress_role_changed'
          AND e.project_id = $1
          AND (e.data->>'number')::bigint = $2
          AND coalesce((e.data->>'finished')::boolean, false) IS TRUE",
    )
    .bind(project_uuid)
    .bind(num_i64)
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .filter(|v: &f64| v.is_finite() && *v >= 0.0);

    let server_workload: f64 = showtimes_db::sqlx::query_scalar::<_, f64>(
        "SELECT count(*)::double precision
        FROM project_progress pp
        JOIN projects p ON p.id = pp.project_id
        WHERE p.server_id = $1
          AND p.status = 'active'
          AND NOT pp.finished",
    )
    .bind(server_uuid)
    .fetch_one(db)
    .await
    .unwrap_or(1.0)
    .max(1.0);

    (
        prev_lag_hours,
        prev_med_3_hours,
        time_since_last_role_h,
        server_workload,
    )
}

fn project_type_key(kind: showtimes_db::m::ProjectType) -> &'static str {
    use showtimes_db::m::ProjectType;
    match kind {
        ProjectType::Movies => "movies",
        ProjectType::Series => "series",
        ProjectType::OVAs => "ova",
        ProjectType::Books => "books",
        ProjectType::Manga => "manga",
        ProjectType::LightNovel => "light_novel",
        ProjectType::Games => "games",
        ProjectType::VisualNovel => "visual_novel",
        ProjectType::Unknown => "unknown",
    }
}

fn get_role(
    roles: &[showtimes_db::m::Role],
    key: impl Into<String>,
) -> async_graphql::Result<&showtimes_db::m::Role> {
    let key = key.into();
    roles.iter().find(|&r| r.key() == key).ok_or(
        GQLError::new(
            format!("Role {key} not found"),
            GQLErrorCode::ProjectRoleNotFound,
        )
        .extend(|e| {
            e.set("key", key);
            e.set(
                "roles",
                roles.iter().map(|r| r.key()).collect::<Vec<&str>>(),
            );
        })
        .build(),
    )
}
