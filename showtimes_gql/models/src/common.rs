//! Some common shared models

use async_graphql::{OutputType, SimpleObject};
use showtimes_db::{
    DatabaseShared,
    page::Page,
    projects::{self, ProjectFilter},
    servers::{self, ServerFilter},
    users::{self, UserFilter},
};
use showtimes_gql_common::{DbErrorExt, GQLErrorCode, PageInfoGQL};
use showtimes_shared::ulid::Ulid;

use super::{projects::ProjectGQL, servers::ServerGQL, users::UserGQL};

/// A paginated data structure
#[derive(SimpleObject)]
#[graphql(concrete(name = "ProjectPaginatedGQL", params(ProjectGQL)))]
#[graphql(concrete(name = "ServerPaginatedGQL", params(ServerGQL)))]
#[graphql(concrete(name = "UserPaginatedGQL", params(UserGQL)))]
pub struct PaginatedGQL<T: OutputType> {
    /// The items list
    nodes: Vec<T>,
    /// The page information
    #[graphql(name = "pageInfo")]
    page_info: PageInfoGQL,
}

impl<T: OutputType> PaginatedGQL<T> {
    /// Create the result from what [`SortOrderGQL::into_page`] asked for
    ///
    /// [`SortOrderGQL::into_page`]: showtimes_gql_common::SortOrderGQL::into_page
    pub fn new<R>(
        mut rows: Vec<R>,
        total: u64,
        page: &Page,
        id: impl Fn(&R) -> Ulid,
        convert: impl Fn(R) -> T,
    ) -> Self {
        let per_page = page.limit.map_or(rows.len() as u32, |limit| limit - 1);
        // The extra entry is where the next page starts
        let next_cursor = rows.get(per_page as usize).map(|next| id(next).into());
        rows.truncate(per_page as usize);

        PaginatedGQL {
            nodes: rows.into_iter().map(convert).collect(),
            page_info: PageInfoGQL::new(total, per_page, next_cursor),
        }
    }
}

impl<T: OutputType> Default for PaginatedGQL<T> {
    fn default() -> Self {
        PaginatedGQL {
            nodes: Vec::new(),
            page_info: PageInfoGQL::default(),
        }
    }
}

impl PaginatedGQL<ProjectGQL> {
    /// Query projects, the filter must already limit this to what the user may see
    pub async fn projects(
        ctx: &async_graphql::Context<'_>,
        filter: &ProjectFilter,
        page: &Page,
    ) -> async_graphql::Result<Self> {
        let db = ctx.data_unchecked::<DatabaseShared>();
        let (rows, total) = tokio::try_join!(
            projects::list(db, filter, page),
            projects::count(db, filter)
        )
        .db_error(GQLErrorCode::ProjectRequestFails)?;

        Ok(Self::new(rows, total, page, |p| p.id, ProjectGQL::from))
    }
}

impl PaginatedGQL<ServerGQL> {
    /// Query servers, the filter must already limit this to what the user may see
    pub async fn servers(
        ctx: &async_graphql::Context<'_>,
        filter: &ServerFilter,
        page: &Page,
        user: Ulid,
    ) -> async_graphql::Result<Self> {
        let db = ctx.data_unchecked::<DatabaseShared>();
        let (rows, total) =
            tokio::try_join!(servers::list(db, filter, page), servers::count(db, filter))
                .db_error(GQLErrorCode::ServerRequestFails)?;

        Ok(Self::new(
            rows,
            total,
            page,
            |s| s.id,
            |s| ServerGQL::from(s).with_current_user(user),
        ))
    }
}

impl PaginatedGQL<UserGQL> {
    /// Query users, only for admins
    pub async fn users(
        ctx: &async_graphql::Context<'_>,
        filter: &UserFilter,
        page: &Page,
    ) -> async_graphql::Result<Self> {
        let db = ctx.data_unchecked::<DatabaseShared>();
        let (rows, total) =
            tokio::try_join!(users::list(db, filter, page), users::count(db, filter))
                .db_error(GQLErrorCode::UserRequestFails)?;

        Ok(Self::new(rows, total, page, |u| u.id, UserGQL::from))
    }
}
