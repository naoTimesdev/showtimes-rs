//! A project events interactor

use async_graphql::{ComplexObject, Object, SimpleObject, Union, dataloader::DataLoader};

use errors::GQLError;
use showtimes_events::m::{ProjectChange, RoleTranslation};
use showtimes_gql_common::{
    data_loader::{ProjectDataLoader, ServerDataLoader, UserDataLoader},
    *,
};
use showtimes_gql_models::{
    projects::{PosterGQL, ProjectGQL, ProjectStatusGQL, RoleTranslationGQL},
    servers::ServerGQL,
    users::UserGQL,
};
use showtimes_shared::ulid::Ulid;

/// A project created event
pub struct ProjectCreatedEventDataGQL {
    id: showtimes_shared::ulid::Ulid,
    title: String,
}

#[Object(name = "ProjectCreatedEventDataGQL")]
impl ProjectCreatedEventDataGQL {
    /// The project ID
    async fn id(&self) -> UlidGQL {
        self.id.into()
    }

    /// The project title
    async fn title(&self) -> &str {
        &self.title
    }

    /// The project information
    async fn project(&self, ctx: &async_graphql::Context<'_>) -> async_graphql::Result<ProjectGQL> {
        let loader = ctx.data_unchecked::<DataLoader<ProjectDataLoader>>();

        let project = loader.load_one(self.id).await?.ok_or_else(|| {
            GQLError::new("Project not found", GQLErrorCode::ProjectNotFound)
                .extend(|e| e.set("id", self.id.to_string()))
        })?;

        let prj_gql = ProjectGQL::from(project);
        Ok(prj_gql
            .with_disable_server_fetch()
            .with_disable_collaboration_fetch())
    }
}

/// One thing that changed in a project
pub struct ProjectChangedEventDataGQL(showtimes_events::m::ProjectChangedEvent);

#[Object(name = "ProjectChangedEventDataGQL")]
impl ProjectChangedEventDataGQL {
    /// The project ID
    async fn id(&self) -> UlidGQL {
        self.0.project.into()
    }

    /// The ID of the server that the project belongs to
    async fn server_id(&self) -> UlidGQL {
        self.0.server.into()
    }

    /// The same for everything that changed at once, also in the projects it is shared with
    async fn batch(&self) -> UlidGQL {
        self.0.batch.into()
    }

    /// Nobody should be told about this one, only update the data
    async fn silent(&self) -> bool {
        self.0.silent
    }

    /// What changed
    async fn change(&self) -> ProjectChangeGQL {
        ProjectChangeGQL::from(&self.0.change)
    }

    /// The project as it is now, `null` if it is deleted
    async fn project(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<ProjectGQL>> {
        let loader = ctx.data_unchecked::<DataLoader<ProjectDataLoader>>();
        let project = loader.load_one(self.0.project).await?;
        Ok(project.map(|project| {
            ProjectGQL::from(project)
                .with_disable_server_fetch()
                .with_disable_collaboration_fetch()
        }))
    }

    /// The server that the project belongs to, `null` if it is deleted
    async fn server(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<ServerGQL>> {
        let loader = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();
        let server = loader.load_one(self.0.server).await?;
        Ok(server.map(|server| ServerGQL::from(server).with_projects_disabled()))
    }
}

/// What changed in a project
#[derive(Union)]
#[graphql(name = "ProjectChangeGQL")]
pub enum ProjectChangeGQL {
    /// It has another title
    Renamed(ProjectRenamedGQL),
    /// The other titles changed
    AliasesChanged(ProjectAliasesChangedGQL),
    /// The links to other services changed
    IntegrationsChanged(ProjectIntegrationsChangedGQL),
    /// It has another poster
    PosterChanged(ProjectPosterChangedGQL),
    /// It was paused, archived or continued
    StatusChanged(ProjectStatusChangedGQL),
    /// There is a new role
    RoleAdded(ProjectRoleAddedGQL),
    /// A role is gone
    RoleRemoved(ProjectRoleRemovedGQL),
    /// A role has another name
    RoleRenamed(ProjectRoleRenamedGQL),
    /// A role has other names in some languages
    RoleTranslated(ProjectRoleTranslatedGQL),
    /// The roles are in another order
    RolesReordered(ProjectRolesReorderedGQL),
    /// Someone else does a role now, or nobody
    StaffChanged(ProjectStaffChangedGQL),
    /// There is a new progress item
    ProgressAdded(ProgressAddedGQL),
    /// A progress item is gone
    ProgressRemoved(ProgressRemovedGQL),
    /// A progress item is scheduled for another time
    ProgressRescheduled(ProgressRescheduledGQL),
    /// The reason why a progress item is late changed
    ProgressDelayChanged(ProgressDelayChangedGQL),
    /// A progress item has another title, or only its number again
    ProgressRenamed(ProgressRenamedGQL),
    /// A role is done with a progress item, or not anymore
    ProgressRoleChanged(ProgressRoleChangedGQL),
    /// Someone else does a role in this item, or again who has it in the project
    ProgressStaffChanged(ProgressStaffChangedGQL),
    /// A progress item is released, or not anymore
    ProgressReleaseChanged(ProgressReleaseChangedGQL),
    /// A progress item that was released already can be found somewhere else
    ProgressLinkChanged(ProgressLinkChangedGQL),
}

/// The project has another title
#[derive(SimpleObject)]
#[graphql(name = "ProjectRenamedGQL")]
pub struct ProjectRenamedGQL {
    /// The title before
    old_title: String,
    /// The title now
    new_title: String,
}

/// The other titles of the project changed
#[derive(SimpleObject)]
#[graphql(name = "ProjectAliasesChangedGQL")]
pub struct ProjectAliasesChangedGQL {
    /// The aliases before
    old_aliases: Vec<String>,
    /// The aliases now
    new_aliases: Vec<String>,
}

/// The links of the project to other services changed
#[derive(SimpleObject)]
#[graphql(name = "ProjectIntegrationsChangedGQL")]
pub struct ProjectIntegrationsChangedGQL {
    /// The integrations before
    old_integrations: Vec<IntegrationIdGQL>,
    /// The integrations now
    new_integrations: Vec<IntegrationIdGQL>,
}

/// The project has another poster, or only another color
#[derive(SimpleObject)]
#[graphql(name = "ProjectPosterChangedGQL")]
pub struct ProjectPosterChangedGQL {
    /// The poster now
    poster: PosterGQL,
}

/// The project was paused, archived or continued
#[derive(SimpleObject)]
#[graphql(name = "ProjectStatusChangedGQL")]
pub struct ProjectStatusChangedGQL {
    /// The status before
    old_status: ProjectStatusGQL,
    /// The status now
    new_status: ProjectStatusGQL,
}

/// There is a new role in the project
#[derive(SimpleObject)]
#[graphql(name = "ProjectRoleAddedGQL")]
pub struct ProjectRoleAddedGQL {
    /// The role key
    key: String,
    /// The role name
    name: String,
}

/// A role is gone, together with its progress in every item
#[derive(SimpleObject)]
#[graphql(name = "ProjectRoleRemovedGQL", complex)]
pub struct ProjectRoleRemovedGQL {
    /// The role key
    key: String,
    /// The role name
    name: String,
    #[graphql(skip)]
    user_id: Option<Ulid>,
}

#[ComplexObject]
impl ProjectRoleRemovedGQL {
    /// Who had the role, `null` for nobody, a deleted user or older events
    async fn user(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<UserGQL>> {
        load_user(ctx, self.user_id).await
    }
}

/// A role has another name
#[derive(SimpleObject)]
#[graphql(name = "ProjectRoleRenamedGQL")]
pub struct ProjectRoleRenamedGQL {
    /// The role key
    key: String,
    /// The name before
    old_name: String,
    /// The name now
    new_name: String,
}

/// A role has other names in some languages
#[derive(SimpleObject)]
#[graphql(name = "ProjectRoleTranslatedGQL")]
pub struct ProjectRoleTranslatedGQL {
    /// The role key
    role: String,
    /// The names before
    old_translations: Vec<RoleTranslationGQL>,
    /// The names now
    new_translations: Vec<RoleTranslationGQL>,
}

/// The roles are in another order
#[derive(SimpleObject)]
#[graphql(name = "ProjectRolesReorderedGQL")]
pub struct ProjectRolesReorderedGQL {
    /// The role keys in the order before, without added or removed roles
    old_order: Vec<String>,
    /// The role keys in the order now, without added or removed roles
    new_order: Vec<String>,
}

/// Someone else does a role now, or nobody
#[derive(SimpleObject)]
#[graphql(name = "ProjectStaffChangedGQL", complex)]
pub struct ProjectStaffChangedGQL {
    /// The role key
    role: String,
    #[graphql(skip)]
    old_user_id: Option<Ulid>,
    #[graphql(skip)]
    new_user_id: Option<Ulid>,
}

#[ComplexObject]
impl ProjectStaffChangedGQL {
    /// Who had the role before, `null` for nobody or a deleted user
    async fn old_user(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<UserGQL>> {
        load_user(ctx, self.old_user_id).await
    }

    /// Who has the role now, `null` for nobody or a deleted user
    async fn new_user(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<UserGQL>> {
        load_user(ctx, self.new_user_id).await
    }
}

/// There is a new progress item
#[derive(SimpleObject)]
#[graphql(name = "ProgressAddedGQL")]
pub struct ProgressAddedGQL {
    /// The item number
    number: u64,
    /// When it is scheduled
    scheduled_at: Option<DateTimeGQL>,
}

/// A progress item is gone
#[derive(SimpleObject)]
#[graphql(name = "ProgressRemovedGQL")]
pub struct ProgressRemovedGQL {
    /// The item number
    number: u64,
}

/// A progress item is scheduled for another time
#[derive(SimpleObject)]
#[graphql(name = "ProgressRescheduledGQL")]
pub struct ProgressRescheduledGQL {
    /// The item number
    number: u64,
    /// When it was scheduled before
    old_scheduled_at: Option<DateTimeGQL>,
    /// When it is scheduled now
    new_scheduled_at: Option<DateTimeGQL>,
}

/// A progress item has a reason why it is late, another one, or none anymore
#[derive(SimpleObject)]
#[graphql(name = "ProgressDelayChangedGQL")]
pub struct ProgressDelayChangedGQL {
    /// The item number
    number: u64,
    /// The reason before, `null` if it was not delayed
    old_reason: Option<String>,
    /// The reason now, `null` if it is not delayed anymore
    new_reason: Option<String>,
}

/// A progress item has another title, or only its number again
#[derive(SimpleObject)]
#[graphql(name = "ProgressRenamedGQL")]
pub struct ProgressRenamedGQL {
    /// The item number
    number: u64,
    /// The title before, `null` if it only had its number
    old_title: Option<String>,
    /// The title now, `null` if it only has its number
    new_title: Option<String>,
}

/// A role is done with a progress item, or not anymore
#[derive(SimpleObject)]
#[graphql(name = "ProgressRoleChangedGQL", complex)]
pub struct ProgressRoleChangedGQL {
    /// The item number
    number: u64,
    /// The role key
    role: String,
    /// If the role is done now
    finished: bool,
    #[graphql(skip)]
    user_id: Option<Ulid>,
}

#[ComplexObject]
impl ProgressRoleChangedGQL {
    /// Who had the role at that time, `null` for nobody or a deleted user.
    ///
    /// This can be someone else than the one who marked it, that is the `actor` of the event.
    async fn user(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<UserGQL>> {
        load_user(ctx, self.user_id).await
    }
}

/// Someone else does a role in this item, or again who has it in the project
#[derive(SimpleObject)]
#[graphql(name = "ProgressStaffChangedGQL", complex)]
pub struct ProgressStaffChangedGQL {
    /// The item number
    number: u64,
    /// The role key
    role: String,
    #[graphql(skip)]
    old_user_id: Option<Ulid>,
    #[graphql(skip)]
    new_user_id: Option<Ulid>,
}

#[ComplexObject]
impl ProgressStaffChangedGQL {
    /// Who did it before, `null` if that was who has the role in the project
    async fn old_user(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<UserGQL>> {
        load_user(ctx, self.old_user_id).await
    }

    /// Who does it now, `null` if that is who has the role in the project
    async fn new_user(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<Option<UserGQL>> {
        load_user(ctx, self.new_user_id).await
    }
}

/// A progress item is released, or not anymore
#[derive(SimpleObject)]
#[graphql(name = "ProgressReleaseChangedGQL")]
pub struct ProgressReleaseChangedGQL {
    /// The item number
    number: u64,
    /// If it is released now
    released: bool,
    /// When it was scheduled
    scheduled_at: Option<DateTimeGQL>,
    /// Where the release can be found
    url: Option<String>,
}

/// A progress item that was released already can be found somewhere else
#[derive(SimpleObject)]
#[graphql(name = "ProgressLinkChangedGQL")]
pub struct ProgressLinkChangedGQL {
    /// The item number
    number: u64,
    /// Where it was before
    old_url: Option<String>,
    /// Where it is now
    new_url: Option<String>,
}

pub(crate) async fn load_user(
    ctx: &async_graphql::Context<'_>,
    id: Option<Ulid>,
) -> async_graphql::Result<Option<UserGQL>> {
    let Some(id) = id else { return Ok(None) };
    let loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();
    let user = loader.load_one(id).await?;
    Ok(user.map(|user| UserGQL::from(user).with_disable_server_fetch()))
}

impl From<&showtimes_events::m::ProjectChangedEvent> for ProjectChangedEventDataGQL {
    fn from(value: &showtimes_events::m::ProjectChangedEvent) -> Self {
        Self(value.clone())
    }
}

impl From<&ProjectChange> for ProjectChangeGQL {
    fn from(value: &ProjectChange) -> Self {
        match value.clone() {
            ProjectChange::Renamed {
                old_title,
                new_title,
            } => Self::Renamed(ProjectRenamedGQL {
                old_title,
                new_title,
            }),
            ProjectChange::AliasesChanged {
                old_aliases,
                new_aliases,
            } => Self::AliasesChanged(ProjectAliasesChangedGQL {
                old_aliases,
                new_aliases,
            }),
            ProjectChange::IntegrationsChanged {
                old_integrations,
                new_integrations,
            } => Self::IntegrationsChanged(ProjectIntegrationsChangedGQL {
                old_integrations: old_integrations.into_iter().map(Into::into).collect(),
                new_integrations: new_integrations.into_iter().map(Into::into).collect(),
            }),
            ProjectChange::PosterChanged { poster } => {
                Self::PosterChanged(ProjectPosterChangedGQL {
                    poster: poster.into(),
                })
            }
            ProjectChange::StatusChanged {
                old_status,
                new_status,
            } => Self::StatusChanged(ProjectStatusChangedGQL {
                old_status: old_status.into(),
                new_status: new_status.into(),
            }),
            ProjectChange::RoleAdded { key, name } => {
                Self::RoleAdded(ProjectRoleAddedGQL { key, name })
            }
            ProjectChange::RoleRemoved { key, name, user } => {
                Self::RoleRemoved(ProjectRoleRemovedGQL {
                    key,
                    name,
                    user_id: user,
                })
            }
            ProjectChange::RoleTranslated {
                role,
                old_translations,
                new_translations,
            } => {
                let to_gql = |list: Vec<RoleTranslation>| {
                    let names = list.into_iter();
                    names
                        .map(|t| RoleTranslationGQL::new(t.locale, t.name))
                        .collect()
                };
                Self::RoleTranslated(ProjectRoleTranslatedGQL {
                    role,
                    old_translations: to_gql(old_translations),
                    new_translations: to_gql(new_translations),
                })
            }
            ProjectChange::RolesReordered {
                old_order,
                new_order,
            } => Self::RolesReordered(ProjectRolesReorderedGQL {
                old_order,
                new_order,
            }),
            ProjectChange::RoleRenamed {
                key,
                old_name,
                new_name,
            } => Self::RoleRenamed(ProjectRoleRenamedGQL {
                key,
                old_name,
                new_name,
            }),
            ProjectChange::StaffChanged {
                role,
                old_user,
                new_user,
            } => Self::StaffChanged(ProjectStaffChangedGQL {
                role,
                old_user_id: old_user,
                new_user_id: new_user,
            }),
            ProjectChange::ProgressAdded {
                number,
                scheduled_at,
            } => Self::ProgressAdded(ProgressAddedGQL {
                number,
                scheduled_at: scheduled_at.map(Into::into),
            }),
            ProjectChange::ProgressRemoved { number } => {
                Self::ProgressRemoved(ProgressRemovedGQL { number })
            }
            ProjectChange::ProgressRescheduled {
                number,
                old_scheduled_at,
                new_scheduled_at,
            } => Self::ProgressRescheduled(ProgressRescheduledGQL {
                number,
                old_scheduled_at: old_scheduled_at.map(Into::into),
                new_scheduled_at: new_scheduled_at.map(Into::into),
            }),
            ProjectChange::ProgressDelayChanged {
                number,
                old_reason,
                new_reason,
            } => Self::ProgressDelayChanged(ProgressDelayChangedGQL {
                number,
                old_reason,
                new_reason,
            }),
            ProjectChange::ProgressRenamed {
                number,
                old_title,
                new_title,
            } => Self::ProgressRenamed(ProgressRenamedGQL {
                number,
                old_title,
                new_title,
            }),
            ProjectChange::ProgressStaffChanged {
                number,
                role,
                old_user,
                new_user,
            } => Self::ProgressStaffChanged(ProgressStaffChangedGQL {
                number,
                role,
                old_user_id: old_user,
                new_user_id: new_user,
            }),
            ProjectChange::ProgressRoleChanged {
                number,
                role,
                finished,
                user,
            } => Self::ProgressRoleChanged(ProgressRoleChangedGQL {
                number,
                role,
                finished,
                user_id: user,
            }),
            ProjectChange::ProgressReleaseChanged {
                number,
                released,
                scheduled_at,
                url,
            } => Self::ProgressReleaseChanged(ProgressReleaseChangedGQL {
                number,
                released,
                scheduled_at: scheduled_at.map(Into::into),
                url,
            }),
            ProjectChange::ProgressLinkChanged {
                number,
                old_url,
                new_url,
            } => Self::ProgressLinkChanged(ProgressLinkChangedGQL {
                number,
                old_url,
                new_url,
            }),
        }
    }
}

/// A project deleted event
#[derive(SimpleObject)]
#[graphql(name = "ProjectDeletedEventDataGQL")]
pub struct ProjectDeletedEventDataGQL {
    /// The project ID that was deleted
    id: UlidGQL,
    /// The ID of the server that the project belonged to
    server_id: UlidGQL,
    /// The title of the project
    title: String,
    /// What it was connected to, empty for older events
    integrations: Vec<IntegrationIdGQL>,
    /// If it was in a collaboration, so that others go on with it
    shared: bool,
}

impl From<showtimes_events::m::ProjectCreatedEvent> for ProjectCreatedEventDataGQL {
    fn from(value: showtimes_events::m::ProjectCreatedEvent) -> Self {
        Self {
            id: value.id(),
            title: value.title().to_string(),
        }
    }
}

impl From<&showtimes_events::m::ProjectCreatedEvent> for ProjectCreatedEventDataGQL {
    fn from(value: &showtimes_events::m::ProjectCreatedEvent) -> Self {
        Self {
            id: value.id(),
            title: value.title().to_string(),
        }
    }
}

impl From<&showtimes_events::m::ProjectDeletedEvent> for ProjectDeletedEventDataGQL {
    fn from(value: &showtimes_events::m::ProjectDeletedEvent) -> Self {
        Self {
            id: value.id().into(),
            server_id: value.server().into(),
            title: value.title().to_string(),
            integrations: value.integrations().iter().map(Into::into).collect(),
            shared: value.shared(),
        }
    }
}
