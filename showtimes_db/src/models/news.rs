use showtimes_shared::{ulid::Ulid, ulid_serializer};

/// Something that everyone who uses the dashboard should know
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    pub id: Ulid,
    pub title: String,
    /// The text, in Markdown
    pub body: String,
    /// Where to read more
    pub link: Option<String>,
    /// Nobody but admins can see it before this
    pub published_at: jiff::Timestamp,
    pub created: jiff::Timestamp,
    pub updated: jiff::Timestamp,
}

impl News {
    /// Create a new instance of [`News`], which is published right away.
    pub fn new(title: impl Into<String>) -> Self {
        let now = jiff::Timestamp::now();
        Self {
            id: ulid_serializer::default(),
            title: title.into(),
            body: String::new(),
            link: None,
            published_at: now,
            created: now,
            updated: now,
        }
    }
}
