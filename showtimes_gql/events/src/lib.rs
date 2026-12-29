#![warn(missing_docs, clippy::empty_docs, rustdoc::broken_intra_doc_links)]
#![doc = include_str!("../../README.md")]

use async_graphql::Object;
use showtimes_db::m::APIKeyCapability;
use showtimes_gql_common::{
    SortOrderGQL, UlidGQL,
    guard::{APIKeyVerify, AuthAPIKeyMinimumGuard},
};
use showtimes_gql_events_models::collaborations::{
    CollabAcceptedEventDataGQL, CollabCreatedEventDataGQL, CollabDeletedEventDataGQL,
    CollabRejectedEventDataGQL, CollabRetractedEventDataGQL,
};
use showtimes_gql_events_models::log::EventLogPaginatedGQL;
use showtimes_gql_events_models::prelude::{EventGQL, EventKindGQL};
use showtimes_gql_events_models::projects::{
    ProjectChangedEventDataGQL, ProjectCreatedEventDataGQL, ProjectDeletedEventDataGQL,
};
use showtimes_gql_events_models::rss::RSSEventGQL;
use showtimes_gql_events_models::servers::{
    ServerCreatedEventDataGQL, ServerDeletedEventDataGQL, ServerPremiumChangedEventDataGQL,
    ServerUpdatedEventDataGQL,
};
use showtimes_gql_events_models::users::{
    UserCreatedEventDataGQL, UserDeletedEventDataGQL, UserMergedEventDataGQL,
    UserUpdatedEventDataGQL,
};

mod executor;
use executor::{query_events, query_events_with_user, query_rss_events};

/// The root query for events queries.
///
/// This providers multiple queries that can be used to
/// get the stored events log for Showtimes API.
#[derive(Clone, Copy)]
pub struct QueryEventsRoot;

/// The root query for events queries.
///
/// This providers multiple queries that can be used to
/// get the stored events log for Showtimes API.
#[Object]
impl QueryEventsRoot {
    /// Events of every kind, the newest first. New posts of RSS feeds are not in here.
    #[graphql(guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::NotAllowed)")]
    async fn log(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "Only what this user did, and what is about their account")] user: Option<
            UlidGQL,
        >,
        #[graphql(desc = "Only events of this kind")] kind: Option<EventKindGQL>,
        #[graphql(
            name = "perPage",
            desc = "The number of events to return, default to 20",
            validator(minimum = 2, maximum = 100)
        )]
        per_page: Option<u32>,
        #[graphql(desc = "The cursor to start from")] cursor: Option<UlidGQL>,
    ) -> async_graphql::Result<EventLogPaginatedGQL> {
        let page = SortOrderGQL::IdDesc.into_page(cursor, per_page);
        EventLogPaginatedGQL::query(ctx, user, kind, &page).await
    }

    /// The user created event, use `watchUserCreated` to get a real-time stream instead.
    #[graphql(
        name = "userCreated",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageUsers))"
    )]
    async fn user_created(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<UserCreatedEventDataGQL>>> {
        query_events_with_user::<showtimes_events::m::UserCreatedEvent, UserCreatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::UserCreated,
        )
        .await
    }

    /// The user updated event, use `watchUserUpdated` to get a real-time stream instead.
    #[graphql(
        name = "userUpdated",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageUsers))"
    )]
    async fn user_updated(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<UserUpdatedEventDataGQL>>> {
        query_events_with_user::<showtimes_events::m::UserUpdatedEvent, UserUpdatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::UserUpdated,
        )
        .await
    }

    /// The user deleted event, use `watchUserDeleted` to get a real-time stream instead.
    #[graphql(
        name = "userDeleted",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageUsers))"
    )]
    async fn user_deleted(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<UserDeletedEventDataGQL>>> {
        query_events::<showtimes_events::m::UserDeletedEvent, UserDeletedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::UserDeleted,
        )
        .await
    }

    /// The user merged event, use `watchUserMerged` to get a real-time stream instead.
    #[graphql(
        name = "userMerged",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageUsers))"
    )]
    async fn user_merged(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<UserMergedEventDataGQL>>> {
        query_events::<showtimes_events::m::UserMergedEvent, UserMergedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::UserMerged,
        )
        .await
    }

    /// The server created event, use `watchServerCreated` to get a real-time stream instead.
    #[graphql(
        name = "serverCreated",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::QueryServers))"
    )]
    async fn server_created(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<ServerCreatedEventDataGQL>>> {
        query_events::<showtimes_events::m::ServerCreatedEvent, ServerCreatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ServerCreated,
        )
        .await
    }

    /// The server updated event, use `watchServerUpdated` to get a real-time stream instead.
    #[graphql(
        name = "serverUpdated",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::QueryServers))"
    )]
    async fn server_updated(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<ServerUpdatedEventDataGQL>>> {
        query_events::<showtimes_events::m::ServerUpdatedEvent, ServerUpdatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ServerUpdated,
        )
        .await
    }

    /// The server deleted event, use `watchServerDeleted` to get a real-time stream instead.
    #[graphql(
        name = "serverDeleted",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::QueryServers))"
    )]
    async fn server_deleted(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<ServerDeletedEventDataGQL>>> {
        query_events::<showtimes_events::m::ServerDeletedEvent, ServerDeletedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ServerDeleted,
        )
        .await
    }

    /// Who gave premium time to a server, or took it away.
    #[graphql(
        name = "serverPremiumChanged",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::QueryServers))"
    )]
    async fn server_premium_changed(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<ServerPremiumChangedEventDataGQL>>> {
        query_events::<
            showtimes_events::m::ServerPremiumChangedEvent,
            ServerPremiumChangedEventDataGQL,
        >(
            ctx,
            id,
            showtimes_events::m::EventKind::ServerPremiumChanged,
        )
        .await
    }

    /// The project created event, use `watchProjectCreated` to get a real-time stream instead.
    #[graphql(
        name = "projectCreated",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::QueryProjects))"
    )]
    async fn project_created(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<ProjectCreatedEventDataGQL>>> {
        query_events::<showtimes_events::m::ProjectCreatedEvent, ProjectCreatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ProjectCreated,
        )
        .await
    }

    /// What changed in projects, use `watchProjectChanged` to get a real-time stream instead.
    #[graphql(
        name = "projectChanged",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::QueryProjects))"
    )]
    async fn project_changed(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<ProjectChangedEventDataGQL>>> {
        query_events::<showtimes_events::m::ProjectChangedEvent, ProjectChangedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ProjectChanged,
        )
        .await
    }

    /// The project deleted event, use `watchProjectDeleted` to get a real-time stream instead.
    #[graphql(
        name = "projectDeleted",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::QueryProjects))"
    )]
    async fn project_deleted(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<ProjectDeletedEventDataGQL>>> {
        query_events::<showtimes_events::m::ProjectDeletedEvent, ProjectDeletedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ProjectDeleted,
        )
        .await
    }

    /// The collaboration created event, use `watchCollabCreated` to get a real-time stream instead.
    #[graphql(
        name = "collabCreated",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collab_created(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<CollabCreatedEventDataGQL>>> {
        query_events::<showtimes_events::m::CollabCreatedEvent, CollabCreatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationCreated,
        )
        .await
    }

    /// The collaboration acceptance event, use `watchCollabAccepted` to get a real-time stream instead.
    #[graphql(
        name = "collabAccepted",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collab_accepted(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<CollabAcceptedEventDataGQL>>> {
        query_events::<showtimes_events::m::CollabAcceptedEvent, CollabAcceptedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationAccepted,
        )
        .await
    }

    /// The collaboration rejection event, use `watchCollabRejected` to get a real-time stream instead.
    #[graphql(
        name = "collabRejected",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collab_rejected(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<CollabRejectedEventDataGQL>>> {
        query_events::<showtimes_events::m::CollabRejectedEvent, CollabRejectedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationRejected,
        )
        .await
    }

    /// The collaboration retraction event, use `watchCollabRetracted` to get a real-time stream instead.
    #[graphql(
        name = "collabRetracted",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collab_retracted(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<CollabRetractedEventDataGQL>>> {
        query_events::<showtimes_events::m::CollabRetractedEvent, CollabRetractedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationRetracted,
        )
        .await
    }

    /// The collaboration deletion or unlinking event, use `watchCollabDeleted` to get a real-time stream instead.
    #[graphql(
        name = "collabDeleted",
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageCollaboration))"
    )]
    async fn collab_deleted(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<EventGQL<CollabDeletedEventDataGQL>>> {
        query_events::<showtimes_events::m::CollabDeletedEvent, CollabDeletedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationDeleted,
        )
        .await
    }

    /// A list of new RSS events, use `watchRSS` to get a real-time stream instead.
    #[graphql(
        guard = "AuthAPIKeyMinimumGuard::new(APIKeyVerify::Specific(APIKeyCapability::ManageRSS))"
    )]
    async fn rss(
        &self,
        ctx: &async_graphql::Context<'_>,
        #[graphql(desc = "The RSS feed ID to query")] feed_id: showtimes_gql_common::UlidGQL,
        #[graphql(desc = "The starting ID to query")] id: showtimes_gql_common::UlidGQL,
    ) -> async_graphql::Result<Vec<RSSEventGQL>> {
        query_rss_events(ctx, feed_id, id).await
    }
}
