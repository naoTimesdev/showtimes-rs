use showtimes_shared::{ulid::Ulid, ulid_serializer};

/// Something that everyone who uses the dashboard should know
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    pub id: Ulid,
    pub message: String,
    /// Where to read more
    pub link: Option<String>,
    pub created: jiff::Timestamp,
    pub updated: jiff::Timestamp,
}

impl News {
    /// Create a new instance of [`News`].
    pub fn new(message: impl Into<String>, link: Option<String>) -> Self {
        let now = jiff::Timestamp::now();
        Self {
            id: ulid_serializer::default(),
            message: message.into(),
            link,
            created: now,
            updated: now,
        }
    }
}
