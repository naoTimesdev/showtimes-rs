//! Events of every kind in one list, for admins

use async_graphql::{Context, Json, Object, SimpleObject, dataloader::DataLoader};
use serde_json::Value;
use showtimes_db::{DatabaseShared, page::Page};
use showtimes_events::{LogEntry, m::EventKind};
use showtimes_gql_common::{
    data_loader::{ProjectDataLoader, ServerDataLoader},
    *,
};
use showtimes_gql_models::{projects::ProjectGQL, servers::ServerGQL, users::UserGQL};

use crate::{prelude::EventKindGQL, projects::load_user};

/// A page of the event log
#[derive(SimpleObject)]
#[graphql(name = "EventLogPaginatedGQL")]
pub struct EventLogPaginatedGQL {
    /// The events, the newest first
    nodes: Vec<EventLogGQL>,
    /// The page information
    #[graphql(name = "pageInfo")]
    page_info: PageInfoGQL,
}

impl EventLogPaginatedGQL {
    /// Query the log, only for admins
    pub async fn query(
        ctx: &Context<'_>,
        kind: Option<EventKindGQL>,
        page: &Page,
    ) -> async_graphql::Result<Self> {
        let db = ctx.data_unchecked::<DatabaseShared>();
        let (mut entries, total) = showtimes_events::log(db, kind.map(Into::into), page)
            .await
            .db_error(GQLErrorCode::EventAdvanceFailure)?;

        let per_page = page.limit.map_or(entries.len(), |limit| limit as usize - 1);
        // The extra entry is where the next page starts
        let next_cursor = entries.get(per_page).map(|next| next.event.id().into());
        entries.truncate(per_page);

        Ok(Self {
            nodes: entries.into_iter().map(EventLogGQL).collect(),
            page_info: PageInfoGQL::new(total, per_page as u32, next_cursor),
        })
    }
}

/// An event of any kind
pub struct EventLogGQL(LogEntry);

#[Object(name = "EventLogGQL")]
impl EventLogGQL {
    /// The event ID
    async fn id(&self) -> UlidGQL {
        self.0.event.id().into()
    }

    /// The event kind information
    async fn kind(&self) -> EventKindGQL {
        self.0.event.kind().into()
    }

    /// The timestamp of the event
    async fn timestamp(&self) -> DateTimeGQL {
        self.0.event.timestamp().into()
    }

    /// The ID of who caused the event, `null` for the system/Owner
    async fn actor(&self) -> Option<&str> {
        self.0.event.actor()
    }

    /// Who caused the event, `null` for the system/Owner or a deleted user
    #[graphql(name = "actorUser")]
    async fn actor_user(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<UserGQL>> {
        let id = self.0.event.actor().and_then(|id| id.parse().ok());
        load_user(ctx, id).await
    }

    /// The user that the event is about, `null` if it is about something else or they are deleted
    async fn user(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<UserGQL>> {
        let id = match self.0.event.kind() {
            EventKind::UserCreated
            | EventKind::UserUpdated
            | EventKind::UserDeleted
            | EventKind::UserMerged => self.0.event.data()["id"].as_str(),
            _ => None,
        };
        load_user(ctx, id.and_then(|id| id.parse().ok())).await
    }

    /// The project that the event is about, `null` if there is none or it is deleted
    async fn project(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<ProjectGQL>> {
        let Some(id) = self.0.project_id else {
            return Ok(None);
        };
        let loader = ctx.data_unchecked::<DataLoader<ProjectDataLoader>>();
        let project = loader.load_one(id).await?;
        Ok(project.map(|project| {
            ProjectGQL::from(project)
                .with_disable_server_fetch()
                .with_disable_collaboration_fetch()
        }))
    }

    /// The server that the event is about, `null` if there is none or it is deleted
    async fn server(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<ServerGQL>> {
        let Some(id) = self.0.server_id else {
            return Ok(None);
        };
        let loader = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();
        let server = loader.load_one(id).await?;
        Ok(server.map(|server| ServerGQL::from(server).with_projects_disabled()))
    }

    /// Everything that was saved about it, but not the hashes of API keys
    async fn data(&self) -> Json<Value> {
        let mut data = self.0.event.data().clone();
        for side in ["before", "after"] {
            let keys = data
                .get_mut(side)
                .and_then(|side| side.get_mut("api_key"))
                .and_then(Value::as_array_mut);
            for key in keys.into_iter().flatten().filter_map(Value::as_object_mut) {
                key.remove("key");
            }
        }
        Json(data)
    }
}
