//! A collection of common model types, also contains the main [`SHEvent`] model.

use showtimes_derive::EnumName;

/// [`EventKind`] represents the kind of event that can be published
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumName)]
#[enum_name(rename_all = "snake_case")]
pub enum EventKind {
    /// User created event
    UserCreated,
    /// User updated event
    UserUpdated,
    /// User deleted event
    UserDeleted,
    /// Two accounts of the same person became one
    UserMerged,
    /// Server created event
    ServerCreated,
    /// Server updated event
    ServerUpdated,
    /// Server deleted event
    ServerDeleted,
    /// Project created event
    ProjectCreated,
    /// Project updated event
    ProjectUpdated,
    /// Project deleted event
    ProjectDeleted,
    /// Project episodes event, this is used to publish information
    /// changes for a single episode of a project.
    ProjectEpisodes,
    /// Collaboration created event
    CollaborationCreated,
    /// Collaboration accepted event
    CollaborationAccepted,
    /// Collaboration rejected event
    CollaborationRejected,
    /// Collaboration deleted event
    CollaborationDeleted,
    /// Collaboration retracted event, used when the initiator cancels
    CollaborationRetracted,
}

impl std::fmt::Display for EventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EventKind::{}", self.to_name())
    }
}

/// The event structure that is broadcasted and stored
#[derive(Clone, Debug)]
pub struct SHEvent<T> {
    /// The ID of the event, this is randomly generated
    pub(crate) id: showtimes_shared::ulid::Ulid,
    /// The event kind
    pub(crate) kind: EventKind,
    /// The event data itself
    pub(crate) data: T,
    /// The actor or the person who initiated the event
    ///
    /// If the event is initiated by the system/Owner, this will be `None`/null
    pub(crate) actor: Option<String>,
    /// The timestamp of the event
    pub(crate) timestamp: jiff::Timestamp,
}

impl<T> SHEvent<T> {
    /// Create a new [`SHEvent`] with the given `kind` and `data`
    pub(crate) fn new(kind: EventKind, data: T, actor: Option<String>) -> Self {
        Self {
            id: showtimes_shared::ulid_serializer::default(),
            kind,
            data,
            actor,
            timestamp: jiff::Timestamp::now(),
        }
    }

    /// Get the ID of the event
    pub fn id(&self) -> showtimes_shared::ulid::Ulid {
        self.id
    }

    /// Get the kind of the event
    pub fn kind(&self) -> EventKind {
        self.kind
    }

    /// Get the data of the event
    pub fn data(&self) -> &T {
        &self.data
    }

    /// Get the actor of the event
    pub fn actor(&self) -> Option<&str> {
        self.actor.as_deref()
    }

    /// Get the timestamp of the event
    pub fn timestamp(&self) -> jiff::Timestamp {
        self.timestamp
    }
}
