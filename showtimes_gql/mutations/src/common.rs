use std::sync::Arc;

use async_graphql::{CustomValidator, Enum, InputObject, Upload, dataloader::DataLoader};
use showtimes_db::{
    DatabaseShared,
    m::{
        ImageMetadata, IntegrationId, Server, ServerCollaborationSync,
        ServerCollaborationSyncTarget, User, UserKind, UserPrivilege,
    },
    sqlx::{Postgres, Transaction},
};
use showtimes_derive::EnumName;
use showtimes_events::{
    Events,
    m::{CollabDeletedEvent, EventKind},
};
use showtimes_fs::{FsFileKind, FsPool};
use showtimes_gql_common::{
    DbErrorExt, GQLErrorCode, IntegrationTypeGQL, data_loader::ServerDataLoader, errors::GQLError,
    image::read_upload_data,
};
use showtimes_session::{ShowtimesAudience, ShowtimesUserSession};
use showtimes_shared::ulid::Ulid;

/// The list of possible integrations actions.
#[derive(Enum, Debug, Copy, Clone, Eq, PartialEq, PartialOrd, Ord, EnumName)]
#[graphql(name = "IntegrationActionGQL", rename_items = "SCREAMING_SNAKE_CASE")]
pub enum IntegrationActionGQL {
    /// Add
    Add,
    /// Update
    Update,
    /// Remove an integration
    Remove,
}

/// An integration input object on what to update
///
/// All fields are required, and the following restrictions are applied:
/// - `originalId` is required for `UPDATE` action
/// - When removing and no ID is found, it will be ignored
/// - When adding, if the ID is found, it will be ignored
#[derive(InputObject, Clone)]
#[graphql(name = "IntegrationInputGQL")]
pub struct IntegrationInputGQL {
    /// The integration ID or name
    pub(crate) id: String,
    /// Original ID of the integration
    ///
    /// Used only for `UPDATE` action
    #[graphql(name = "originalId")]
    pub(crate) original_id: Option<String>,
    /// The integration type
    pub(crate) kind: IntegrationTypeGQL,
    /// The integration action
    pub(crate) action: IntegrationActionGQL,
}

impl IntegrationInputGQL {
    /// Check if valid
    pub fn raise_if_invalid(
        &self,
    ) -> Result<(), async_graphql::InputValueError<IntegrationInputGQL>> {
        if self.action == IntegrationActionGQL::Update && self.original_id.is_none() {
            Err(
                async_graphql::InputValueError::custom("originalId is required for UPDATE action")
                    .with_extension("field", "originalId")
                    .with_extension("id", self.id.clone())
                    .with_extension("kind", self.kind),
            )
        } else {
            Ok(())
        }
    }
}

/// A simple validator for the integration input
pub struct IntegrationValidator {
    limit: Vec<IntegrationActionGQL>,
}

impl IntegrationValidator {
    /// Create a new integration validator
    pub fn new() -> Self {
        Self {
            limit: vec![
                IntegrationActionGQL::Add,
                IntegrationActionGQL::Update,
                IntegrationActionGQL::Remove,
            ],
        }
    }

    /// Create a new integration validator with a custom limit
    pub fn with_limit(limit: Vec<IntegrationActionGQL>) -> Self {
        Self { limit }
    }
}

impl CustomValidator<Vec<IntegrationInputGQL>> for IntegrationValidator {
    fn check(
        &self,
        value: &Vec<IntegrationInputGQL>,
    ) -> Result<(), async_graphql::InputValueError<Vec<IntegrationInputGQL>>> {
        for (idx, vs) in value.iter().enumerate() {
            vs.raise_if_invalid().map_err(|_| {
                async_graphql::InputValueError::custom("One or more integrations are invalid")
                    .with_extension("index", idx)
                    .with_extension("error", "missing field(s)")
                    .with_extension("kind", vs.kind)
                    .with_extension("action", vs.action)
                    .with_extension("id", vs.id.clone())
            })?;

            // Check if the action is valid
            if !self.limit.contains(&vs.action) {
                return Err(async_graphql::InputValueError::custom(
                    "Action not allowed for this input field",
                )
                .with_extension("index", idx)
                .with_extension("id", vs.id.clone())
                .with_extension("action", vs.action));
            }
        }

        Ok(())
    }
}

impl CustomValidator<IntegrationInputGQL> for IntegrationValidator {
    fn check(
        &self,
        value: &IntegrationInputGQL,
    ) -> Result<(), async_graphql::InputValueError<IntegrationInputGQL>> {
        value.raise_if_invalid()?;

        // Check if the action is valid
        if !self.limit.contains(&value.action) {
            return Err(async_graphql::InputValueError::custom(
                "Action not allowed for this input field",
            )
            .with_extension("id", value.id.clone())
            .with_extension("action", value.action));
        }

        Ok(())
    }
}

impl CustomValidator<Option<IntegrationInputGQL>> for IntegrationValidator {
    fn check(
        &self,
        value: &Option<IntegrationInputGQL>,
    ) -> Result<(), async_graphql::InputValueError<Option<IntegrationInputGQL>>> {
        if let Some(vs) = value {
            vs.raise_if_invalid().map_err(|_| {
                async_graphql::InputValueError::custom("Integration is invalid")
                    .with_extension("error", "missing field(s)")
                    .with_extension("kind", vs.kind)
                    .with_extension("action", vs.action)
                    .with_extension("id", vs.id.clone())
            })?;

            // Check if the action is valid
            if !self.limit.contains(&vs.action) {
                return Err(async_graphql::InputValueError::custom(
                    "Action not allowed for this input field",
                )
                .with_extension("id", vs.id.clone())
                .with_extension("action", vs.action));
            }
        }

        Ok(())
    }
}

impl CustomValidator<Option<Vec<IntegrationInputGQL>>> for IntegrationValidator {
    fn check(
        &self,
        value: &Option<Vec<IntegrationInputGQL>>,
    ) -> Result<(), async_graphql::InputValueError<Option<Vec<IntegrationInputGQL>>>> {
        if let Some(vs_opt) = value {
            for (idx, vs) in vs_opt.iter().enumerate() {
                vs.raise_if_invalid().map_err(|_| {
                    async_graphql::InputValueError::custom("One or more integrations are invalid")
                        .with_extension("index", idx)
                        .with_extension("error", "missing field(s)")
                        .with_extension("kind", vs.kind)
                        .with_extension("action", vs.action)
                        .with_extension("id", vs.id.clone())
                })?;

                // Check if the action is valid
                if !self.limit.contains(&vs.action) {
                    return Err(async_graphql::InputValueError::custom(
                        "Action not allowed for this input field",
                    )
                    .with_extension("index", idx)
                    .with_extension("id", vs.id.clone())
                    .with_extension("action", vs.action));
                }
            }
        }

        Ok(())
    }
}

impl From<IntegrationInputGQL> for showtimes_db::m::IntegrationId {
    fn from(value: IntegrationInputGQL) -> Self {
        showtimes_db::m::IntegrationId::new(value.id, value.kind.into())
    }
}

impl From<&IntegrationInputGQL> for showtimes_db::m::IntegrationId {
    fn from(value: &IntegrationInputGQL) -> Self {
        showtimes_db::m::IntegrationId::new(value.id.clone(), value.kind.into())
    }
}

pub struct NonEmptyValidator;

impl CustomValidator<Vec<String>> for NonEmptyValidator {
    fn check(
        &self,
        value: &Vec<String>,
    ) -> Result<(), async_graphql::InputValueError<Vec<String>>> {
        for (idx, vs) in value.iter().enumerate() {
            if vs.trim().is_empty() {
                return Err(
                    async_graphql::InputValueError::custom("Value cannot be empty")
                        .with_extension("index", idx)
                        .with_extension("value", vs.clone()),
                );
            }
        }

        Ok(())
    }
}

impl CustomValidator<Option<Vec<String>>> for NonEmptyValidator {
    fn check(
        &self,
        value: &Option<Vec<String>>,
    ) -> Result<(), async_graphql::InputValueError<Option<Vec<String>>>> {
        if let Some(vs_val) = value {
            for (idx, vs) in vs_val.iter().enumerate() {
                if vs.trim().is_empty() {
                    return Err(
                        async_graphql::InputValueError::custom("Value cannot be empty")
                            .with_extension("index", idx)
                            .with_extension("value", vs.clone()),
                    );
                }
            }
        }

        Ok(())
    }
}

/// Only links for a browser, an empty one is for removing it
pub(crate) struct ValidateLink;

impl CustomValidator<String> for ValidateLink {
    fn check(&self, value: &String) -> Result<(), async_graphql::InputValueError<String>> {
        let value = value.trim();
        let is_link = url::Url::parse(value)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.as_str().len() <= 512);
        if value.is_empty() || is_link {
            return Ok(());
        }
        Err(async_graphql::InputValueError::custom(
            "Must be a http or https link, at most 512 characters",
        ))
    }
}

/// Start the transaction of a change
pub(crate) async fn begin(
    ctx: &async_graphql::Context<'_>,
) -> async_graphql::Result<Transaction<'static, Postgres>> {
    ctx.data_unchecked::<DatabaseShared>()
        .begin()
        .await
        .db_error(GQLErrorCode::InternalServerError)
}

/// Start collecting the events of a change made by this user, the master key has no account to name
pub(crate) fn events_by(ctx: &async_graphql::Context<'_>, user: &User) -> Events {
    let session = ctx.data_opt::<ShowtimesUserSession>();
    Events::new((!user.id.is_nil()).then(|| user.id.to_string())).orchestrated(
        session.is_some_and(|s| s.get_claims().get_audience() == ShowtimesAudience::MasterKey),
    )
}

/// Get a server, but only if the user has at least this privilege on it
pub(crate) async fn server_with_privilege(
    ctx: &async_graphql::Context<'_>,
    user: &User,
    id: Ulid,
    minimum: UserPrivilege,
) -> async_graphql::Result<Server> {
    let loader = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();
    let server = loader.load_one(id).await?.ok_or_else(|| {
        GQLError::new("Server not found", GQLErrorCode::ServerNotFound)
            .extend(|e| e.set("id", id.to_string()))
    })?;

    // Admins and the Owner may manage every server
    let current = server.owners.iter().find(|o| o.id == user.id);
    if user.kind != UserKind::User || current.is_some_and(|o| o.privilege >= minimum) {
        return Ok(server);
    }

    GQLError::new(
        "User does not have permission to do this on the server",
        GQLErrorCode::UserInsufficientPrivilege,
    )
    .extend(|e| {
        e.set("id", id.to_string());
        e.set("required", minimum.to_string());
        e.set("is_in_server", current.is_some());
        if let Some(current) = current {
            e.set("current", current.privilege.to_string());
        }
    })
    .into()
}

/// Apply changes to a list of integrations, returns if there is any difference
pub(crate) fn update_integrations(
    user: &User,
    integrations: &mut Vec<IntegrationId>,
    changes: &[IntegrationInputGQL],
) -> async_graphql::Result<bool> {
    let mut any_changes = false;

    for change in changes {
        let integration = IntegrationId::from(change);
        // The bot can change everything on FansubDB, so nobody may choose what it changes for them
        if integration.kind().is_fansubdb()
            && change.action != IntegrationActionGQL::Remove
            && user.kind == UserKind::User
        {
            return GQLError::new(
                "Only the bot can link to FansubDB",
                GQLErrorCode::UserInsufficientPrivilege,
            )
            .extend(|e| {
                e.set("id", integration.id());
                e.set("kind", change.kind);
            })
            .into();
        }

        match change.action {
            IntegrationActionGQL::Add => {
                if !integrations.contains(&integration) {
                    integrations.push(integration);
                    any_changes = true;
                }
            }
            IntegrationActionGQL::Update => {
                let original = change.original_id.as_deref();
                let current = integrations
                    .iter_mut()
                    .find(|i| Some(i.id()) == original)
                    .ok_or_else(|| {
                        GQLError::new("Integration not found", GQLErrorCode::IntegrationNotFound)
                            .extend(|e| e.set("id", original.unwrap_or_default()))
                    })?;
                *current = integration;
                any_changes = true;
            }
            IntegrationActionGQL::Remove => {
                let count = integrations.len();
                integrations.retain(|i| *i != integration);
                any_changes |= integrations.len() != count;
            }
        }
    }

    Ok(any_changes)
}

/// Check an uploaded image, then store it.
///
/// Returns where it is stored and the content.
pub(crate) async fn store_image(
    ctx: &async_graphql::Context<'_>,
    upload: Upload,
    id: Ulid,
    name: &str,
    parent: Option<Ulid>,
) -> async_graphql::Result<(ImageMetadata, Vec<u8>)> {
    let read_error = |err: std::io::Error| {
        GQLError::new(
            format!("Failed to read image upload: {err}"),
            GQLErrorCode::IOError,
        )
        .extend(|e| e.set("id", id.to_string()))
    };

    let file = tokio::fs::File::from_std(upload.value(ctx).map_err(read_error)?.content);
    let (format, content) = read_upload_data(file).await.map_err(read_error)?;

    let image = store_image_content(
        ctx,
        content.clone(),
        id,
        name,
        format.as_extension(),
        parent,
    )
    .await?;
    Ok((image, content))
}

/// Store an image that is known to be valid
pub(crate) async fn store_image_content(
    ctx: &async_graphql::Context<'_>,
    content: Vec<u8>,
    id: Ulid,
    name: &str,
    extension: &str,
    parent: Option<Ulid>,
) -> async_graphql::Result<ImageMetadata> {
    // Browsers and Discord keep an image for days, so a new one needs another address.
    // shortcut: the old one stays until its server is deleted, clean them up if they need too much space
    let version = showtimes_shared::ulid_serializer::default();
    let filename = format!("{name}-{version}.{extension}");
    let parent = parent.map(|p| p.to_string());

    ctx.data_unchecked::<Arc<FsPool>>()
        .file_stream_upload(
            id,
            &filename,
            std::io::Cursor::new(content),
            parent.as_deref(),
            Some(FsFileKind::Images),
        )
        .await
        .map_err(|err| {
            tracing::error!("Failed to store image {filename} of {id}: {err}");
            GQLError::new("Failed to store the image", GQLErrorCode::ImageUploadError)
                .extend(|e| e.set("id", id.to_string()))
        })?;

    Ok(ImageMetadata::new(
        FsFileKind::Images.to_name(),
        id,
        &filename,
        extension,
        parent,
    ))
}

/// Add the events of projects that leave their collaboration, `is_leaving` tells which ones do
pub(crate) fn push_collab_left(
    events: &mut Events,
    syncs: &[ServerCollaborationSync],
    is_leaving: impl Fn(&ServerCollaborationSyncTarget) -> bool,
) {
    for sync in syncs {
        let (leaving, staying): (Vec<&ServerCollaborationSyncTarget>, Vec<_>) =
            sync.projects.iter().partition(|p| is_leaving(p));
        for project in leaving {
            events.push_in(
                project.server,
                Some(project.project),
                EventKind::CollaborationDeleted,
                CollabDeletedEvent::new(sync.id, project, staying.len() < 2),
            );
        }
    }
}

pub(crate) fn is_string_set(value: &Option<String>) -> bool {
    if let Some(value) = value {
        !value.trim().is_empty()
    } else {
        false
    }
}

pub(crate) fn is_vec_set<T>(value: &Option<Vec<T>>) -> bool {
    if let Some(value) = value {
        !value.is_empty()
    } else {
        false
    }
}
