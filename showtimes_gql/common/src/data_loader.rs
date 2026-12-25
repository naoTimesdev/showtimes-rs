//! Data loader implementations

use std::{collections::HashMap, ops::Deref};

use async_graphql::{
    FieldError,
    dataloader::{DataLoader, Loader},
    runtime::{TokioSpawner, TokioTimer},
};
use showtimes_db::{DatabaseShared, collabs, m, premiums, projects, rss, servers, users};
use showtimes_shared::ulid::Ulid;

use crate::{DbErrorExt, GQLErrorCode};

/// Make a loader ready to use, this has to be called on the Tokio runtime
pub fn start<T>(loader: T) -> DataLoader<T> {
    DataLoader::new(loader, TokioSpawner::current(), TokioTimer::default())
}

macro_rules! data_loaders {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        pub struct $name {
            db: DatabaseShared,
        }

        impl $name {
            /// Create a new data loader
            pub fn new(db: &DatabaseShared) -> Self {
                Self { db: db.clone() }
            }
        }
    )+};
}

macro_rules! ulid_keys {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $name(Ulid);

        impl $name {
            /// Create the key from the ID
            pub fn new(id: Ulid) -> Self {
                Self(id)
            }
        }

        impl Deref for $name {
            type Target = Ulid;

            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }
    )+};
}

data_loaders! {
    /// A data loader for the user model
    UserDataLoader,
    /// A data loader for the project model
    ProjectDataLoader,
    /// A data loader for the server model
    ServerDataLoader,
    /// A data loader for the server sync/collab model
    ServerSyncLoader,
    /// A data loader for the server collab invite model
    ServerInviteLoader,
    /// A data loader for the RSS feed model
    RSSFeedLoader,
    /// A data loader for the server premium model
    ServerPremiumLoader,
}

ulid_keys! {
    /// Load what this owns: the projects of a server, or the servers of a user
    ServerOwnerId,
    /// Load the collaborations of a server
    ServerSyncServerId,
    /// Load the RSS feeds of a server
    RSSFeedServer,
    /// Load the premium periods of a server
    ServerPremiumServer,
}

/// Load a user by Discord ID
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiscordIdLoad(pub String);

/// Load a server, only if the user is a member of it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ServerAndOwnerId {
    server: Ulid,
    owner: Ulid,
}

impl ServerAndOwnerId {
    /// Initialize a new server and owner ID
    pub fn new(server: Ulid, owner: Ulid) -> Self {
        Self { server, owner }
    }
}

/// Load the collaboration of a project
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ServerSyncIds {
    server: Ulid,
    project: Ulid,
}

impl ServerSyncIds {
    /// Initialize a new server sync project and server ID
    pub fn new(server: Ulid, project: Ulid) -> Self {
        Self { server, project }
    }
}

/// Collect rows under one or more keys
fn group<K: Eq + std::hash::Hash, V: Clone>(
    rows: Vec<V>,
    keys_of: impl Fn(&V) -> Vec<K>,
) -> HashMap<K, Vec<V>> {
    let mut groups: HashMap<K, Vec<V>> = HashMap::new();
    for row in rows {
        for key in keys_of(&row) {
            groups.entry(key).or_default().push(row.clone());
        }
    }
    groups
}

fn to_ulids<K: Deref<Target = Ulid>>(keys: &[K]) -> Vec<Ulid> {
    keys.iter().map(|key| **key).collect()
}

impl Loader<Ulid> for UserDataLoader {
    type Value = m::User;
    type Error = FieldError;

    async fn load(&self, keys: &[Ulid]) -> Result<HashMap<Ulid, m::User>, FieldError> {
        let rows = users::find_by_ids(&self.db, keys)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?;
        Ok(rows.into_iter().map(|user| (user.id, user)).collect())
    }
}

impl Loader<DiscordIdLoad> for UserDataLoader {
    type Value = m::User;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[DiscordIdLoad],
    ) -> Result<HashMap<DiscordIdLoad, m::User>, FieldError> {
        let ids: Vec<String> = keys.iter().map(|key| key.0.clone()).collect();
        let rows = users::find_by_discord_ids(&self.db, &ids)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?;
        Ok(rows
            .into_iter()
            .filter_map(|user| {
                let id = user.discord_meta.as_ref()?.id.clone();
                Some((DiscordIdLoad(id), user))
            })
            .collect())
    }
}

impl Loader<showtimes_shared::APIKey> for UserDataLoader {
    type Value = m::User;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[showtimes_shared::APIKey],
    ) -> Result<HashMap<showtimes_shared::APIKey, m::User>, FieldError> {
        let rows = users::find_by_api_keys(&self.db, keys)
            .await
            .db_error(GQLErrorCode::UserRequestFails)?;
        Ok(keys
            .iter()
            .filter_map(|key| {
                let has_key = |user: &&m::User| user.api_key.iter().any(|k| k.key == *key);
                rows.iter().find(has_key).map(|user| (*key, user.clone()))
            })
            .collect())
    }
}

impl Loader<Ulid> for ProjectDataLoader {
    type Value = m::Project;
    type Error = FieldError;

    async fn load(&self, keys: &[Ulid]) -> Result<HashMap<Ulid, m::Project>, FieldError> {
        let rows = projects::find_by_ids(&self.db, keys)
            .await
            .db_error(GQLErrorCode::ProjectRequestFails)?;
        Ok(rows.into_iter().map(|proj| (proj.id, proj)).collect())
    }
}

impl Loader<ServerOwnerId> for ProjectDataLoader {
    type Value = Vec<m::Project>;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[ServerOwnerId],
    ) -> Result<HashMap<ServerOwnerId, Vec<m::Project>>, FieldError> {
        let rows = projects::find_by_servers(&self.db, &to_ulids(keys))
            .await
            .db_error(GQLErrorCode::ProjectRequestFails)?;
        Ok(group(rows, |proj| vec![ServerOwnerId(proj.creator)]))
    }
}

impl Loader<Ulid> for ServerDataLoader {
    type Value = m::Server;
    type Error = FieldError;

    async fn load(&self, keys: &[Ulid]) -> Result<HashMap<Ulid, m::Server>, FieldError> {
        let rows = servers::find_by_ids(&self.db, keys)
            .await
            .db_error(GQLErrorCode::ServerRequestFails)?;
        Ok(rows.into_iter().map(|srv| (srv.id, srv)).collect())
    }
}

impl Loader<ServerOwnerId> for ServerDataLoader {
    type Value = Vec<m::Server>;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[ServerOwnerId],
    ) -> Result<HashMap<ServerOwnerId, Vec<m::Server>>, FieldError> {
        let rows = servers::find_by_members(&self.db, &to_ulids(keys))
            .await
            .db_error(GQLErrorCode::ServerRequestFails)?;
        Ok(group(rows, |srv| {
            srv.owners.iter().map(|o| ServerOwnerId(o.id)).collect()
        }))
    }
}

impl Loader<ServerAndOwnerId> for ServerDataLoader {
    type Value = m::Server;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[ServerAndOwnerId],
    ) -> Result<HashMap<ServerAndOwnerId, m::Server>, FieldError> {
        let ids: Vec<Ulid> = keys.iter().map(|key| key.server).collect();
        let servers = Loader::<Ulid>::load(self, &ids).await?;
        Ok(keys
            .iter()
            .filter_map(|key| {
                let server = servers.get(&key.server)?;
                let is_member = server.owners.iter().any(|o| o.id == key.owner);
                is_member.then(|| (*key, server.clone()))
            })
            .collect())
    }
}

impl Loader<Ulid> for ServerSyncLoader {
    type Value = m::ServerCollaborationSync;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[Ulid],
    ) -> Result<HashMap<Ulid, m::ServerCollaborationSync>, FieldError> {
        let rows = collabs::find_syncs_by_ids(&self.db, keys)
            .await
            .db_error(GQLErrorCode::ServerSyncRequestFails)?;
        Ok(rows.into_iter().map(|sync| (sync.id, sync)).collect())
    }
}

impl Loader<ServerSyncServerId> for ServerSyncLoader {
    type Value = Vec<m::ServerCollaborationSync>;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[ServerSyncServerId],
    ) -> Result<HashMap<ServerSyncServerId, Vec<m::ServerCollaborationSync>>, FieldError> {
        let rows = collabs::find_syncs_by_servers(&self.db, &to_ulids(keys))
            .await
            .db_error(GQLErrorCode::ServerSyncRequestFails)?;
        Ok(group(rows, |sync| {
            let mut servers: Vec<Ulid> = sync.projects.iter().map(|p| p.server).collect();
            // A server can have several projects in the same collaboration
            servers.sort_unstable();
            servers.dedup();
            servers.into_iter().map(ServerSyncServerId).collect()
        }))
    }
}

impl Loader<ServerSyncIds> for ServerSyncLoader {
    type Value = m::ServerCollaborationSync;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[ServerSyncIds],
    ) -> Result<HashMap<ServerSyncIds, m::ServerCollaborationSync>, FieldError> {
        let ids: Vec<Ulid> = keys.iter().map(|key| key.project).collect();
        let rows = collabs::find_syncs_by_projects(&self.db, &ids)
            .await
            .db_error(GQLErrorCode::ServerSyncRequestFails)?;
        Ok(rows
            .iter()
            .flat_map(|sync| {
                sync.projects
                    .iter()
                    .map(|p| (ServerSyncIds::new(p.server, p.project), sync.clone()))
            })
            .collect())
    }
}

impl Loader<Ulid> for ServerInviteLoader {
    type Value = m::ServerCollaborationInvite;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[Ulid],
    ) -> Result<HashMap<Ulid, m::ServerCollaborationInvite>, FieldError> {
        let rows = collabs::find_invites_by_ids(&self.db, keys)
            .await
            .db_error(GQLErrorCode::ServerInviteRequestFails)?;
        Ok(rows.into_iter().map(|inv| (inv.id, inv)).collect())
    }
}

impl Loader<Ulid> for RSSFeedLoader {
    type Value = m::RSSFeed;
    type Error = FieldError;

    async fn load(&self, keys: &[Ulid]) -> Result<HashMap<Ulid, m::RSSFeed>, FieldError> {
        let rows = rss::find_by_ids(&self.db, keys)
            .await
            .db_error(GQLErrorCode::RSSFeedRequestFails)?;
        Ok(rows.into_iter().map(|feed| (feed.id, feed)).collect())
    }
}

impl Loader<RSSFeedServer> for RSSFeedLoader {
    type Value = Vec<m::RSSFeed>;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[RSSFeedServer],
    ) -> Result<HashMap<RSSFeedServer, Vec<m::RSSFeed>>, FieldError> {
        let rows = rss::find_by_servers(&self.db, &to_ulids(keys))
            .await
            .db_error(GQLErrorCode::RSSFeedRequestFails)?;
        Ok(group(rows, |feed| vec![RSSFeedServer(feed.creator)]))
    }
}

impl Loader<Ulid> for ServerPremiumLoader {
    type Value = m::ServerPremium;
    type Error = FieldError;

    async fn load(&self, keys: &[Ulid]) -> Result<HashMap<Ulid, m::ServerPremium>, FieldError> {
        let rows = premiums::find_by_ids(&self.db, keys)
            .await
            .db_error(GQLErrorCode::ServerPremiumRequestFails)?;
        Ok(rows.into_iter().map(|prem| (prem.id, prem)).collect())
    }
}

impl Loader<ServerPremiumServer> for ServerPremiumLoader {
    type Value = Vec<m::ServerPremium>;
    type Error = FieldError;

    async fn load(
        &self,
        keys: &[ServerPremiumServer],
    ) -> Result<HashMap<ServerPremiumServer, Vec<m::ServerPremium>>, FieldError> {
        let rows = premiums::find_by_servers(&self.db, &to_ulids(keys))
            .await
            .db_error(GQLErrorCode::ServerPremiumRequestFails)?;
        Ok(group(rows, |prem| vec![ServerPremiumServer(prem.target)]))
    }
}
