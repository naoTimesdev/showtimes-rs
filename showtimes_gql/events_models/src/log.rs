//! Events of every kind in one list, for admins of Showtimes or of one server

use std::collections::HashSet;

use async_graphql::{Context, Json, Object, SimpleObject, dataloader::DataLoader};
use serde_json::Value;
use showtimes_db::{DatabaseShared, m::UserPrivilege, page::Page, users};
use showtimes_events::{LogEntry, m::EventKind};
use showtimes_gql_common::{
    data_loader::{ProjectDataLoader, ServerDataLoader, UserDataLoader},
    errors::GQLError,
    *,
};
use showtimes_gql_models::{projects::ProjectGQL, servers::ServerGQL, users::UserGQL};
use showtimes_shared::ulid::Ulid;

use crate::{prelude::EventKindGQL, projects::load_user};

/// Where changes of a project have the ID of someone with a role
const STAFF_KEYS: [&str; 3] = ["user", "old_user", "new_user"];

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
    /// Query the whole log, only for admins of Showtimes
    pub async fn query(
        ctx: &Context<'_>,
        user: Option<UlidGQL>,
        kind: Option<EventKindGQL>,
        page: &Page,
    ) -> async_graphql::Result<Self> {
        Self::load(ctx, None, user.map(|id| *id), kind, page, |_| false).await
    }

    /// Query the log of one server, only for its admins.
    ///
    /// Who acted or had a role is hidden if they are not in the server now. They can be from another one,
    /// because projects in a collaboration share their changes and staff.
    pub async fn query_server(
        ctx: &Context<'_>,
        id: UlidGQL,
        kind: Option<EventKindGQL>,
        page: &Page,
    ) -> async_graphql::Result<Self> {
        let loader = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();
        let server = loader.load_one(*id).await?.ok_or_else(|| {
            GQLError::new("Server not found", GQLErrorCode::ServerNotFound)
                .extend(|e| e.set("id", id.to_string()))
        })?;
        ServerGQL::from(server).require_privilege(ctx, UserPrivilege::Admin)?;

        let db = ctx.data_unchecked::<DatabaseShared>();
        let people: HashSet<String> = users::find_by_server(db, *id)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?
            .into_iter()
            .map(|user| user.id.to_string())
            .collect();
        let is_outsider = |actor: &str| !people.contains(actor);
        Self::load(ctx, Some(*id), None, kind, page, is_outsider).await
    }

    async fn load(
        ctx: &Context<'_>,
        server: Option<Ulid>,
        user: Option<Ulid>,
        kind: Option<EventKindGQL>,
        page: &Page,
        is_outsider: impl Fn(&str) -> bool,
    ) -> async_graphql::Result<Self> {
        let db = ctx.data_unchecked::<DatabaseShared>();
        let (mut entries, total) =
            showtimes_events::log(db, server, user, kind.map(Into::into), page)
                .await
                .db_error(GQLErrorCode::EventAdvanceFailure)?;

        let per_page = page.limit.map_or(entries.len(), |limit| limit as usize - 1);
        // The extra entry is where the next page starts
        let next_cursor = entries.get(per_page).map(|next| next.event.id().into());
        entries.truncate(per_page);

        let nodes = entries.into_iter().map(|entry| {
            let mut data = entry.event.data().clone();
            for key in STAFF_KEYS {
                if let Some(Value::String(id)) = data.get_mut(key)
                    && is_outsider(id)
                {
                    *id = "hidden".to_string();
                }
            }
            for side in ["before", "after"] {
                let keys = data
                    .get_mut(side)
                    .and_then(|side| side.get_mut("api_key"))
                    .and_then(Value::as_array_mut);
                for key in keys.into_iter().flatten().filter_map(Value::as_object_mut) {
                    key.remove("key");
                }
            }
            // The ID of another server, `partners` has its name
            if server.is_some()
                && let Some(data) = data.as_object_mut()
            {
                data.remove("partners");
            }
            EventLogGQL {
                by_outsider: entry.event.actor().is_some_and(&is_outsider),
                data,
                entry,
            }
        });
        Ok(Self {
            nodes: nodes.collect(),
            page_info: PageInfoGQL::new(total, per_page as u32, next_cursor),
        })
    }
}

/// An event of any kind
pub struct EventLogGQL {
    entry: LogEntry,
    /// What was saved, without what may not be shown
    data: Value,
    by_outsider: bool,
}

impl EventLogGQL {
    /// Who caused it, if that may be shown
    fn shown_actor(&self) -> Option<&str> {
        self.entry.event.actor().filter(|_| !self.by_outsider)
    }
}

#[Object(name = "EventLogGQL")]
impl EventLogGQL {
    /// The event ID
    async fn id(&self) -> UlidGQL {
        self.entry.event.id().into()
    }

    /// The event kind information
    async fn kind(&self) -> EventKindGQL {
        self.entry.event.kind().into()
    }

    /// The timestamp of the event
    async fn timestamp(&self) -> DateTimeGQL {
        self.entry.event.timestamp().into()
    }

    /// The ID of who caused the event, `null` for the system and the master key, or if `byOutsider`
    async fn actor(&self) -> Option<&str> {
        self.shown_actor()
    }

    /// If it came from a service with the master key, like the bot. With an actor it did that for them, without one
    /// by itself. Always `false` for events that were saved before this was known.
    async fn orchestrated(&self) -> bool {
        self.entry.orchestrated
    }

    /// Someone who is not in the server caused the event, so it is not shown who. Only in the log of a server.
    #[graphql(name = "byOutsider")]
    async fn by_outsider(&self) -> bool {
        self.by_outsider
    }

    /// Who caused the event, `null` for the system and the master key, a deleted user, or if `byOutsider`
    #[graphql(name = "actorUser")]
    async fn actor_user(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<UserGQL>> {
        let id = self.shown_actor().and_then(|id| id.parse().ok());
        load_user(ctx, id).await
    }

    /// The user that the event is about, `null` if it is about something else or they are deleted
    async fn user(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<UserGQL>> {
        let id = match self.entry.event.kind() {
            EventKind::UserCreated
            | EventKind::UserUpdated
            | EventKind::UserDeleted
            | EventKind::UserMerged
            | EventKind::UserSecurityChanged => self.entry.event.data()["id"].as_str(),
            _ => None,
        };
        load_user(ctx, id.and_then(|id| id.parse().ok())).await
    }

    /// The people whose IDs are in `data`, like who got a role. Without those who are deleted.
    async fn people(&self, ctx: &Context<'_>) -> async_graphql::Result<Vec<UserGQL>> {
        let data = &self.data;
        let staff = STAFF_KEYS.map(|key| &data[key]);
        let members = ["before", "after"]
            .into_iter()
            .filter_map(|side| data[side]["owners"].as_array())
            .flatten()
            .map(|member| &member["id"]);
        let ids: HashSet<Ulid> = staff
            .into_iter()
            .chain(members)
            .filter_map(|id| id.as_str()?.parse().ok())
            .collect();

        let loader = ctx.data_unchecked::<DataLoader<UserDataLoader>>();
        let people = loader.load_many(ids).await?.into_values();
        Ok(people
            .map(|user| UserGQL::from(user).with_disable_server_fetch())
            .collect())
    }

    /// The names of the servers on the other side of a collaboration, without those that are deleted
    async fn partners(&self, ctx: &Context<'_>) -> async_graphql::Result<Vec<String>> {
        let ids: Vec<Ulid> = self.entry.event.data()["partners"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str()?.parse().ok())
            .collect();
        let loader = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();
        let mut servers = loader.load_many(ids.iter().copied()).await?;
        Ok(ids
            .iter()
            .filter_map(|id| servers.remove(id))
            .map(|server| server.name)
            .collect())
    }

    /// The project that the event is about, `null` if there is none or it is deleted
    async fn project(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<ProjectGQL>> {
        let Some(id) = self.entry.project_id else {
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
        let Some(id) = self.entry.server_id else {
            return Ok(None);
        };
        let loader = ctx.data_unchecked::<DataLoader<ServerDataLoader>>();
        let server = loader.load_one(id).await?;
        Ok(server.map(|server| ServerGQL::from(server).with_projects_disabled()))
    }

    /// Everything that was saved about it, without the hashes of API keys. In the log of a server, the ID of someone
    /// with a role who is not in there is `hidden`, and `partners` is only the field of the event.
    async fn data(&self) -> Json<&Value> {
        Json(&self.data)
    }
}
