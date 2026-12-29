//! A collection of prelude/common types and traits

use async_graphql::{Enum, OutputType, SimpleObject};
use showtimes_gql_common::{DateTimeGQL, UlidGQL, queries::ServerQueryUser};

use super::{
    collaborations::{
        CollabAcceptedEventDataGQL, CollabCreatedEventDataGQL, CollabDeletedEventDataGQL,
        CollabRejectedEventDataGQL, CollabRetractedEventDataGQL,
    },
    projects::{
        ProjectChangedEventDataGQL, ProjectCreatedEventDataGQL, ProjectDeletedEventDataGQL,
    },
    servers::{
        ServerCreatedEventDataGQL, ServerDeletedEventDataGQL, ServerPremiumChangedEventDataGQL,
        ServerUpdatedEventDataGQL,
    },
    users::{
        UserCreatedEventDataGQL, UserDeletedEventDataGQL, UserMergedEventDataGQL,
        UserUpdatedEventDataGQL,
    },
};

/// Implement the [`QueryNew`] trait for a type
pub trait QueryNew<O> {
    /// Create a new event data with specific user request.
    fn new(data: &O, user: ServerQueryUser) -> Self;
}

/// Represents the kind of event that can be published
#[derive(Enum, Debug, Copy, Clone, Eq, PartialEq, PartialOrd, Ord)]
#[graphql(
    name = "EventKindGQL",
    remote = "showtimes_events::m::EventKind",
    rename_items = "SCREAMING_SNAKE_CASE"
)]
pub enum EventKindGQL {
    /// User created event
    UserCreated = 1,
    /// User updated event
    UserUpdated = 2,
    /// User deleted event
    UserDeleted = 3,
    /// Two accounts of the same person became one
    UserMerged = 4,
    /// How someone logs in changed: the password, the email address or a passkey
    UserSecurityChanged = 5,
    /// Server created event
    ServerCreated = 10,
    /// Server updated event
    ServerUpdated = 11,
    /// Server deleted event
    ServerDeleted = 12,
    /// Server got premium time, or lost it
    ServerPremiumChanged = 13,
    /// Project created event
    ProjectCreated = 20,
    /// One thing changed in a project
    ProjectChanged = 21,
    /// Project deleted event
    ProjectDeleted = 22,
    /// Someone added an RSS feed
    FeedCreated = 30,
    /// The settings of an RSS feed changed, or it failed too often and is off now
    FeedUpdated = 31,
    /// Someone removed an RSS feed
    FeedDeleted = 32,
    /// Collaboration created event
    CollaborationCreated = 40,
    /// Collaboration accepted event
    CollaborationAccepted = 41,
    /// Collaboration rejected event
    CollaborationRejected = 42,
    /// Collaboration deleted event
    CollaborationDeleted = 43,
    /// Collaboration retracted event, used when the initiator cancels
    CollaborationRetracted = 44,
    /// An admin wrote news
    NewsCreated = 50,
    /// An admin changed news
    NewsUpdated = 51,
    /// An admin deleted news
    NewsDeleted = 52,
}

/// The event structure that is broadcasted and stored
#[derive(SimpleObject)]
#[graphql(concrete(name = "UserCreatedEventGQL", params(UserCreatedEventDataGQL)))]
#[graphql(concrete(name = "UserUpdatedEventGQL", params(UserUpdatedEventDataGQL)))]
#[graphql(concrete(name = "UserDeletedEventGQL", params(UserDeletedEventDataGQL)))]
#[graphql(concrete(name = "UserMergedEventGQL", params(UserMergedEventDataGQL)))]
#[graphql(concrete(name = "ServerCreatedEventGQL", params(ServerCreatedEventDataGQL)))]
#[graphql(concrete(name = "ServerUpdatedEventGQL", params(ServerUpdatedEventDataGQL)))]
#[graphql(concrete(name = "ServerDeletedEventGQL", params(ServerDeletedEventDataGQL)))]
#[graphql(concrete(
    name = "ServerPremiumChangedEventGQL",
    params(ServerPremiumChangedEventDataGQL)
))]
#[graphql(concrete(name = "ProjectCreatedEventGQL", params(ProjectCreatedEventDataGQL)))]
#[graphql(concrete(name = "ProjectChangedEventGQL", params(ProjectChangedEventDataGQL)))]
#[graphql(concrete(name = "ProjectDeletedEventGQL", params(ProjectDeletedEventDataGQL)))]
#[graphql(concrete(name = "CollabCreatedEventGQL", params(CollabCreatedEventDataGQL)))]
#[graphql(concrete(name = "CollabAcceptedEventGQL", params(CollabAcceptedEventDataGQL)))]
#[graphql(concrete(name = "CollabRejectedEventGQL", params(CollabRejectedEventDataGQL)))]
#[graphql(concrete(name = "CollabRetractedEventGQL", params(CollabRetractedEventDataGQL)))]
#[graphql(concrete(name = "CollabDeletedEventGQL", params(CollabDeletedEventDataGQL)))]
pub struct EventGQL<T: OutputType> {
    /// The event ID
    id: UlidGQL,
    /// The event data information
    data: T,
    /// The event kind information
    kind: EventKindGQL,
    /// The actor or the person who initiated the event
    ///
    /// This is an ULID compatible string
    ///
    /// If the event is initiated by the system/Owner, this will be `null`
    actor: Option<String>,
    /// The timestamp of the event
    timestamp: DateTimeGQL,
}

impl<T> EventGQL<T>
where
    T: OutputType,
{
    /// Wrap the converted data of a saved or published event
    pub fn from_event<O>(event: &showtimes_events::m::SHEvent<O>, data: T) -> Self {
        Self {
            id: event.id().into(),
            data,
            kind: event.kind().into(),
            actor: event.actor().map(|a| a.to_string()),
            timestamp: event.timestamp().into(),
        }
    }
}
