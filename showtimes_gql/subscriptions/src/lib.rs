#![warn(missing_docs, clippy::empty_docs, rustdoc::broken_intra_doc_links)]
#![doc = include_str!("../../README.md")]

use std::sync::LazyLock;

use executor::{stream_events, stream_events_with_user, stream_rss_events};
use futures_util::Stream;

use async_graphql::{Context, Subscription};

use showtimes_gql_common::{UserKindGQL, guard, queries::ServerQueryUser};
use showtimes_gql_events_models::collaborations::{
    CollabAcceptedEventDataGQL, CollabCreatedEventDataGQL, CollabDeletedEventDataGQL,
    CollabRejectedEventDataGQL, CollabRetractedEventDataGQL,
};
use showtimes_gql_events_models::prelude::EventGQL;
use showtimes_gql_events_models::projects::{
    ProjectCreatedEventDataGQL, ProjectDeletedEventDataGQL, ProjectEpisodeUpdatedEventDataGQL,
    ProjectUpdatedEventDataGQL,
};
use showtimes_gql_events_models::rss::RSSEventGQL;
use showtimes_gql_events_models::servers::{
    ServerCreatedEventDataGQL, ServerDeletedEventDataGQL, ServerUpdatedEventDataGQL,
};
use showtimes_gql_events_models::users::{
    UserCreatedEventDataGQL, UserDeletedEventDataGQL, UserMergedEventDataGQL,
    UserUpdatedEventDataGQL,
};

mod executor;

static STUBBED_ADMIN: LazyLock<ServerQueryUser> = LazyLock::new(|| {
    ServerQueryUser::new(
        showtimes_shared::ulid_serializer::default(),
        showtimes_db::m::UserKind::Admin,
    )
});

/// The main Subscription Root type for the GraphQL schema. This is where all the subscription are defined.
pub struct SubscriptionRoot;

/// The main Subscription Root type for the GraphQL schema. This is where all the subscription are defined.
#[Subscription]
impl SubscriptionRoot {
    /// Watch for user created events
    #[graphql(
        name = "watchUserCreated",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_user_created(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<UserCreatedEventDataGQL>> + use<> {
        stream_events_with_user::<showtimes_events::m::UserCreatedEvent, UserCreatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::UserCreated,
            *STUBBED_ADMIN,
        )
    }

    /// Watch for user updates events
    #[graphql(
        name = "watchUserUpdated",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_user_updated(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<UserUpdatedEventDataGQL>> + use<> {
        stream_events_with_user::<showtimes_events::m::UserUpdatedEvent, UserUpdatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::UserUpdated,
            *STUBBED_ADMIN,
        )
    }

    /// Watch for user deleted events
    #[graphql(
        name = "watchUserDeleted",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_user_deleted(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<UserDeletedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::UserDeletedEvent, UserDeletedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::UserDeleted,
        )
    }

    /// Watch for user merged events
    #[graphql(
        name = "watchUserMerged",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_user_merged(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<UserMergedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::UserMergedEvent, UserMergedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::UserMerged,
        )
    }

    /// Watch for server created events
    #[graphql(
        name = "watchServerCreated",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_server_created(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<ServerCreatedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::ServerCreatedEvent, ServerCreatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ServerCreated,
        )
    }

    /// Watch for server updates events
    #[graphql(
        name = "watchServerUpdated",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_server_updated(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<ServerUpdatedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::ServerUpdatedEvent, ServerUpdatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ServerUpdated,
        )
    }

    /// Watch for server deleted events
    #[graphql(
        name = "watchServerDeleted",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_server_deleted(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<ServerDeletedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::ServerDeletedEvent, ServerDeletedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ServerDeleted,
        )
    }

    /// Watch for project created events
    #[graphql(
        name = "watchProjectCreated",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_project_created(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<ProjectCreatedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::ProjectCreatedEvent, ProjectCreatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ProjectCreated,
        )
    }

    /// Watch for project updates events
    #[graphql(
        name = "watchProjectUpdated",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_project_updated(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<ProjectUpdatedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::ProjectUpdatedEvent, ProjectUpdatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ProjectUpdated,
        )
    }

    /// Watch for project episodes update events
    #[graphql(
        name = "watchProjectEpisodeUpdated",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_project_episode_updated(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<ProjectEpisodeUpdatedEventDataGQL>> + use<> {
        stream_events::<
            showtimes_events::m::ProjectEpisodeUpdatedEvent,
            ProjectEpisodeUpdatedEventDataGQL,
        >(ctx, id, showtimes_events::m::EventKind::ProjectEpisodes)
    }

    /// Watch for project deleted events
    #[graphql(
        name = "watchProjectDeleted",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_project_deleted(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<ProjectDeletedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::ProjectDeletedEvent, ProjectDeletedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::ProjectDeleted,
        )
    }

    /// Watch for collaboration created events
    #[graphql(
        name = "watchCollabCreated",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_collab_created(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<CollabCreatedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::CollabCreatedEvent, CollabCreatedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationCreated,
        )
    }

    /// Watch for collaboration acceptances events
    #[graphql(
        name = "watchCollabAccepted",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_collab_accepted(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<CollabAcceptedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::CollabAcceptedEvent, CollabAcceptedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationAccepted,
        )
    }

    /// Watch for collaboration rejection events
    #[graphql(
        name = "watchCollabRejected",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_collab_rejected(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<CollabRejectedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::CollabRejectedEvent, CollabRejectedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationRejected,
        )
    }

    /// Watch for collaboration retraction events
    #[graphql(
        name = "watchCollabRetracted",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_collab_retracted(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<CollabRetractedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::CollabRetractedEvent, CollabRetractedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationRetracted,
        )
    }

    /// Watch for collaboration deleted events
    #[graphql(
        name = "watchCollabDeleted",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)",
        visible = "guard::visible_minimum_admin"
    )]
    async fn watch_collab_deleted(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = EventGQL<CollabDeletedEventDataGQL>> + use<> {
        stream_events::<showtimes_events::m::CollabDeletedEvent, CollabDeletedEventDataGQL>(
            ctx,
            id,
            showtimes_events::m::EventKind::CollaborationDeleted,
        )
    }

    /// Watch for new RSS entries, from one feed or from all of them
    #[graphql(
        name = "watchRSS",
        guard = "guard::AuthUserMinimumGuard::new(UserKindGQL::Admin)"
    )]
    async fn watch_rss_entry(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Only watch this RSS feed")] feed_id: Option<
            showtimes_gql_common::UlidGQL,
        >,
        #[graphql(desc = "The starting ID to query")] id: Option<showtimes_gql_common::UlidGQL>,
    ) -> impl Stream<Item = RSSEventGQL> + use<> {
        stream_rss_events(ctx, feed_id, id)
    }
}
