//! A collection of collaboration events model

use serde::{Deserialize, Serialize};
use showtimes_db::m::{ServerCollaborationInvite, ServerCollaborationSync};
use showtimes_derive::EventModel;
use showtimes_shared::ulid::Ulid;

/// The other one in an invite
fn other_server(invite: &ServerCollaborationInvite, server: Ulid) -> Vec<Ulid> {
    let (source, target) = (invite.source.server, invite.target.server);
    vec![if source == server { target } else { source }]
}

/// A collab created event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct CollabCreatedEvent {
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    /// The servers on the other side, not in events from before this was added
    #[serde(default, with = "showtimes_shared::ulid_list_serializer")]
    partners: Vec<Ulid>,
}

impl CollabCreatedEvent {
    /// Create a new collab created event, for the log of `server`
    pub fn new(invite: &ServerCollaborationInvite, server: Ulid) -> Self {
        Self {
            id: invite.id,
            partners: other_server(invite, server),
        }
    }
}

/// A collab accepted event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct CollabAcceptedEvent {
    /// The original invite ID
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    /// The created sync ID
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    sync_id: showtimes_shared::ulid::Ulid,
    /// The servers on the other side, not in events from before this was added
    #[serde(default, with = "showtimes_shared::ulid_list_serializer")]
    partners: Vec<Ulid>,
}

impl CollabAcceptedEvent {
    /// Create a new collab accepted event, for the log of `server`
    pub fn new(id: Ulid, sync: &ServerCollaborationSync, server: Ulid) -> Self {
        let servers = sync.projects.iter().map(|p| p.server);
        Self {
            id,
            sync_id: sync.id,
            partners: servers.filter(|id| *id != server).collect(),
        }
    }
}

/// A collab rejected event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct CollabRejectedEvent {
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    /// The servers on the other side, not in events from before this was added
    #[serde(default, with = "showtimes_shared::ulid_list_serializer")]
    partners: Vec<Ulid>,
}

impl CollabRejectedEvent {
    /// Create a new collab rejected event, for the log of `server`
    pub fn new(invite: &ServerCollaborationInvite, server: Ulid) -> Self {
        Self {
            id: invite.id,
            partners: other_server(invite, server),
        }
    }
}

/// A collab retracted event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct CollabRetractedEvent {
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    /// The servers on the other side, not in events from before this was added
    #[serde(default, with = "showtimes_shared::ulid_list_serializer")]
    partners: Vec<Ulid>,
}

impl CollabRetractedEvent {
    /// Create a new collab retracted event, for the log of `server`
    pub fn new(invite: &ServerCollaborationInvite, server: Ulid) -> Self {
        Self {
            id: invite.id,
            partners: other_server(invite, server),
        }
    }
}

/// A collab deleted event
#[derive(Debug, Clone, Serialize, Deserialize, EventModel)]
pub struct CollabDeletedEvent {
    /// The sync ID
    #[serde(with = "showtimes_shared::ulid_serializer")]
    #[event_copy]
    id: showtimes_shared::ulid::Ulid,
    /// The project that detached
    #[event_copy]
    target: showtimes_db::m::ServerCollaborationSyncTarget,
    /// Is the whole collab deleted or just the sync
    #[event_copy]
    is_deleted: bool,
    /// The servers on the other side, not in events from before this was added
    #[serde(default, with = "showtimes_shared::ulid_list_serializer")]
    partners: Vec<Ulid>,
}

impl CollabDeletedEvent {
    /// Create a new collab deleted event
    pub fn new(
        sync: &ServerCollaborationSync,
        target: &showtimes_db::m::ServerCollaborationSyncTarget,
        is_deleted: bool,
    ) -> Self {
        let servers = sync.projects.iter().map(|p| p.server);
        Self {
            id: sync.id,
            target: *target,
            is_deleted,
            partners: servers.filter(|id| *id != target.server).collect(),
        }
    }
}
