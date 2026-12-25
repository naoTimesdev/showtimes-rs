//! Some common queries models and functions

/// The config for querying servers
#[derive(Debug, Clone, Copy)]
pub struct ServerQueryUser {
    /// The user ID
    id: showtimes_shared::ulid::Ulid,
    /// The user kind
    kind: showtimes_db::m::UserKind,
}

impl ServerQueryUser {
    /// Create a new server query user
    pub fn new(id: showtimes_shared::ulid::Ulid, kind: showtimes_db::m::UserKind) -> Self {
        ServerQueryUser { id, kind }
    }

    /// Get the user ID
    pub fn id(&self) -> showtimes_shared::ulid::Ulid {
        self.id
    }

    /// Get the user kind
    pub fn kind(&self) -> showtimes_db::m::UserKind {
        self.kind
    }

    /// Convert the information of this query into a [`async_graphql::Value`].
    ///
    /// Mainly used as extra context for the [`async_graphql::ErrorExtensionValues`].
    pub fn as_graphql_value(&self) -> async_graphql::Value {
        let mut data =
            async_graphql::indexmap::IndexMap::<async_graphql::Name, async_graphql::Value>::new();
        data.entry(async_graphql::Name::new("id"))
            .or_insert(async_graphql::Value::String(self.id.to_string()));
        data.entry(async_graphql::Name::new("kind"))
            .or_insert(async_graphql::Value::String(
                self.kind.to_name().to_string(),
            ));

        async_graphql::Value::Object(data)
    }
}

impl From<&showtimes_db::m::User> for ServerQueryUser {
    fn from(user: &showtimes_db::m::User) -> Self {
        ServerQueryUser::new(user.id, user.kind)
    }
}

impl From<showtimes_db::m::User> for ServerQueryUser {
    fn from(user: showtimes_db::m::User) -> Self {
        ServerQueryUser::new(user.id, user.kind)
    }
}
