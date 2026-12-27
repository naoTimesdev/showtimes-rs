//! A stats models list

use async_graphql::{Object, SimpleObject};
use showtimes_db::{
    DatabaseShared,
    projects::{self, ProjectFilter},
};
use showtimes_gql_common::{DbErrorExt, GQLErrorCode};

/// The stats object for projects
#[derive(SimpleObject)]
#[graphql(name = "StatsProjectsGQL")]
pub struct StatsProjectsGQL {
    /// The total projects
    total: u64,
    /// Total of projects with every progress item released
    finished: u64,
    /// Total of active projects that are not finished, so without paused and archived ones
    ongoing: u64,
    /// Total of released progress items
    released_items: u64,
    /// Total of progress items whose scheduled date has passed but are not released, only of active projects
    waiting_items: u64,
}

impl StatsProjectsGQL {
    /// Count the projects that this filter finds
    pub async fn count(
        ctx: &async_graphql::Context<'_>,
        filter: &ProjectFilter,
    ) -> async_graphql::Result<Self> {
        let stats = projects::stats(ctx.data_unchecked::<DatabaseShared>(), filter)
            .await
            .db_error(GQLErrorCode::ProjectRequestFails)?;

        Ok(Self {
            total: stats.total as u64,
            finished: stats.finished as u64,
            ongoing: stats.ongoing as u64,
            released_items: stats.released_items as u64,
            waiting_items: stats.waiting_items as u64,
        })
    }
}

/// The stats object
pub struct StatsGQL {
    server: showtimes_db::m::Server,
}

#[Object(name = "StatsGQL")]
impl StatsGQL {
    /// Owners count in the server
    async fn owners(&self) -> u64 {
        self.server.owners.len() as u64
    }

    /// Project stats in the server
    async fn projects(
        &self,
        ctx: &async_graphql::Context<'_>,
    ) -> async_graphql::Result<StatsProjectsGQL> {
        let filter = ProjectFilter {
            servers: Some(vec![self.server.id]),
            ..Default::default()
        };
        StatsProjectsGQL::count(ctx, &filter).await
    }
}

impl StatsGQL {
    /// Create a new stats
    pub fn new(server: showtimes_db::m::Server) -> Self {
        Self { server }
    }
}
