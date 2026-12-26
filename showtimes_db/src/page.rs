//! Sorting and keyset pagination, shared by everything that can be listed

use showtimes_shared::{ulid::Ulid, ulid_to_uuid};
use sqlx::{Postgres, QueryBuilder};

/// What to sort by, the ID is always used to break ties
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Id,
    /// The name, title or username
    Name,
    Created,
    Updated,
}

/// Which part of a list to return
#[derive(Debug, Clone, Copy, Default)]
pub struct Page {
    pub sort: SortBy,
    pub descending: bool,
    /// The first entry of this page
    pub cursor: Option<Ulid>,
    /// Everything if `None`
    pub limit: Option<u32>,
}

impl Page {
    /// Add the cursor condition, the order and the limit to a query that already has a `WHERE`.
    ///
    /// The table must be aliased to `t`.
    pub(crate) fn push_to(
        &self,
        query: &mut QueryBuilder<Postgres>,
        table: &'static str,
        name_column: &'static str,
    ) {
        let column = match self.sort {
            SortBy::Id => "id",
            SortBy::Name => name_column,
            SortBy::Created => "created",
            SortBy::Updated => "updated",
        };
        let (compare, order) = if self.descending {
            ("<=", "DESC")
        } else {
            (">=", "ASC")
        };

        if let Some(cursor) = self.cursor {
            query
                .push(format_args!(
                    " AND (t.{column}, t.id) {compare} (SELECT c.{column}, c.id FROM {table} c WHERE c.id = "
                ))
                .push_bind(ulid_to_uuid(cursor))
                .push(")");
        }
        query.push(format_args!(" ORDER BY t.{column} {order}, t.id {order}"));
        if let Some(limit) = self.limit {
            query.push(" LIMIT ").push_bind(i64::from(limit));
        }
    }

    /// The cursor entry is always part of its own page, so an empty page means that it is gone
    pub(crate) fn check<T>(&self, rows: Vec<T>) -> sqlx::Result<Vec<T>> {
        if self.cursor.is_some() && rows.is_empty() {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(rows)
    }
}
