//! Conversions between our types and what PostgreSQL stores

use serde::{Serialize, de::DeserializeOwned};
use showtimes_shared::{ulid::Ulid, ulid_to_uuid, uuid_to_ulid};
use sqlx::{Row, postgres::PgRow, types::Json};
use uuid::Uuid;

pub(crate) fn to_uuids(ids: &[Ulid]) -> Vec<Uuid> {
    ids.iter().copied().map(ulid_to_uuid).collect()
}

pub(crate) fn to_ulids(ids: Vec<Uuid>) -> Vec<Ulid> {
    ids.into_iter().map(uuid_to_ulid).collect()
}

/// Enums are stored as text, with their serde name
pub(crate) fn enum_text<T: Serialize>(value: &T) -> sqlx::Result<String> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => Ok(text),
        Ok(other) => Err(sqlx::Error::Encode(
            format!("expected a text value, got {other}").into(),
        )),
        Err(err) => Err(sqlx::Error::Encode(err.into())),
    }
}

use crate::m::ImageMetadata;

pub(crate) fn optional_image(row: &PgRow, prefix: &str) -> sqlx::Result<Option<ImageMetadata>> {
    let kind: Option<String> = row.try_get(format!("{prefix}_kind").as_str())?;
    let Some(kind) = kind else {
        return Ok(None);
    };
    Ok(Some(ImageMetadata {
        kind,
        key: row.try_get(format!("{prefix}_key").as_str())?,
        filename: row.try_get(format!("{prefix}_filename").as_str())?,
        format: row.try_get(format!("{prefix}_format").as_str())?,
        parent: row.try_get(format!("{prefix}_parent").as_str())?,
    }))
}

pub(crate) fn required_image(row: &PgRow, prefix: &str) -> sqlx::Result<ImageMetadata> {
    Ok(ImageMetadata {
        kind: row.try_get(format!("{prefix}_kind").as_str())?,
        key: row.try_get(format!("{prefix}_key").as_str())?,
        filename: row.try_get(format!("{prefix}_filename").as_str())?,
        format: row.try_get(format!("{prefix}_format").as_str())?,
        parent: row.try_get(format!("{prefix}_parent").as_str())?,
    })
}

/// Shortcuts to read our types from a row
pub(crate) trait RowExt {
    fn ulid(&self, column: &str) -> sqlx::Result<Ulid>;
    fn timestamp(&self, column: &str) -> sqlx::Result<jiff::Timestamp>;
    fn json<T: DeserializeOwned>(&self, column: &str) -> sqlx::Result<T>;
    fn enumeration<T: DeserializeOwned>(&self, column: &str) -> sqlx::Result<T>;
}

impl RowExt for PgRow {
    fn ulid(&self, column: &str) -> sqlx::Result<Ulid> {
        self.try_get(column).map(uuid_to_ulid)
    }

    fn timestamp(&self, column: &str) -> sqlx::Result<jiff::Timestamp> {
        self.try_get::<jiff_sqlx::Timestamp, _>(column)
            .map(|ts| ts.to_jiff())
    }

    fn json<T: DeserializeOwned>(&self, column: &str) -> sqlx::Result<T> {
        // Through `Value`, since `Json<T>` would need `T: 'static`
        let Json(value) = self.try_get::<Json<serde_json::Value>, _>(column)?;
        decode(column, value)
    }

    fn enumeration<T: DeserializeOwned>(&self, column: &str) -> sqlx::Result<T> {
        decode(column, serde_json::Value::String(self.try_get(column)?))
    }
}

fn decode<T: DeserializeOwned>(column: &str, value: serde_json::Value) -> sqlx::Result<T> {
    serde_json::from_value(value).map_err(|err| sqlx::Error::ColumnDecode {
        index: column.to_string(),
        source: err.into(),
    })
}
