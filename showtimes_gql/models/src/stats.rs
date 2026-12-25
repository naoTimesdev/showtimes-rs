//! A stats models list

use async_graphql::{Object, SimpleObject};
use showtimes_db::{DatabaseShared, projects};
use showtimes_gql_common::{DbErrorExt, GQLErrorCode};

/// The stats object for projects
#[derive(SimpleObject)]
#[graphql(name = "StatsProjectsGQL")]
pub struct StatsProjectsGQL {
    /// The total projects
    total: u64,
    /// Total of finished projects
    ///
    /// This depends if all the project has "released" or "finished" status toggled
    finished: u64,
    /// Total of projects in progress
    ///
    /// Inverse of finished projects
    unfinished: u64,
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
        let db = ctx.data_unchecked::<DatabaseShared>();
        let stats = projects::stats(db, self.server.id)
            .await
            .db_error(GQLErrorCode::ProjectRequestFails)?;

        Ok(StatsProjectsGQL {
            total: stats.total as u64,
            finished: stats.finished as u64,
            unfinished: (stats.total - stats.finished) as u64,
        })
    }
}

impl StatsGQL {
    /// Create a new stats
    pub fn new(server: showtimes_db::m::Server) -> Self {
        Self { server }
    }
}
