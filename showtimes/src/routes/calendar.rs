//! The releases as a file for calendar apps. They cannot log in, so the key is in the address.

use std::fmt::Write;

use axum::{
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use jiff::{Timestamp, ToSpan};
use showtimes_db::{
    DatabaseShared, calendars,
    m::ProjectStatus,
    projects::{self, ItemFilter, ProjectFilter},
    sqlx,
};
use showtimes_shared::APIKey;

use crate::state::SharedShowtimesState;

const MAX_ITEMS: u32 = 500;

pub async fn user_calendar(
    Path(file): Path<String>,
    State(state): State<SharedShowtimesState>,
) -> Response {
    let key = file.strip_suffix(".ics").unwrap_or(&file);
    let Ok(key) = uuid::Uuid::parse_str(key) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match create_calendar(&state.db, APIKey::from_uuid(key), &state.config.ui_url).await {
        Ok(Some(calendar)) => (
            [
                (header::CONTENT_TYPE, "text/calendar; charset=utf-8"),
                (header::CACHE_CONTROL, "private, max-age=600"),
            ],
            calendar,
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(err) => {
            tracing::error!("Failed to create a calendar: {err:?}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn create_calendar(
    db: &DatabaseShared,
    key: APIKey,
    ui_url: &str,
) -> sqlx::Result<Option<String>> {
    let Some(user) = calendars::find_user(db, key).await? else {
        return Ok(None);
    };
    // Looked up every time, so who leaves a server does not see it here anymore
    let visible = ProjectFilter {
        member: Some(user),
        status: Some(ProjectStatus::Active),
        ..Default::default()
    };
    let now = Timestamp::now();
    let items = ItemFilter {
        from: now.checked_sub((30 * 24).hours()).ok(),
        ..Default::default()
    };
    let (items, _) = projects::list_items(db, &visible, &items, MAX_ITEMS).await?;
    let mut ids: Vec<_> = items.iter().map(|(id, _)| *id).collect();
    ids.sort();
    ids.dedup();
    let projects = projects::find_by_ids(db, &ids).await?;

    let mut calendar = String::new();
    let mut line = |text: String| add_line(&mut calendar, &text);
    line("BEGIN:VCALENDAR".to_string());
    line("VERSION:2.0".to_string());
    line("PRODID:-//naoTimes//Showtimes//EN".to_string());
    line("X-WR-CALNAME:Showtimes".to_string());
    line("REFRESH-INTERVAL;VALUE=DURATION:PT1H".to_string());
    line("X-PUBLISHED-TTL:PT1H".to_string());
    for (id, number) in items {
        let Some(project) = projects.iter().find(|project| project.id == id) else {
            continue;
        };
        let Some(item) = project.find_progress(number) else {
            continue;
        };
        let Some(scheduled_at) = item.scheduled_at else {
            continue;
        };
        let title = match &item.title {
            Some(title) => format!("{} {title}", project.title),
            None if project.progress.len() == 1 => project.title.clone(),
            None => format!("{} #{number}", project.title),
        };
        line("BEGIN:VEVENT".to_string());
        line(format!("UID:{id}-{number}@showtimes"));
        line(format!("DTSTAMP:{}", format_time(project.updated)));
        line(format!("DTSTART:{}", format_time(scheduled_at)));
        line(format!("SUMMARY:{}", escape(&title)));
        let ui_url = ui_url.trim_end_matches('/');
        line(format!("URL:{ui_url}/dashboard/projects/{id}"));
        // It does not take the time of anyone
        line("TRANSP:TRANSPARENT".to_string());
        line("END:VEVENT".to_string());
    }
    line("END:VCALENDAR".to_string());
    Ok(Some(calendar))
}

fn format_time(at: Timestamp) -> impl std::fmt::Display {
    at.strftime("%Y%m%dT%H%M%SZ")
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | ';' | ',' => escaped.extend(['\\', c]),
            '\n' => escaped.push_str("\\n"),
            c if c.is_control() => {}
            c => escaped.push(c),
        }
    }
    escaped
}

/// Lines have at most 75 bytes, a longer one goes on after a space
fn add_line(calendar: &mut String, text: &str) {
    let mut length = 0;
    for c in text.chars() {
        if length + c.len_utf8() > 75 {
            calendar.push_str("\r\n ");
            length = 1;
        }
        let _ = calendar.write_char(c);
        length += c.len_utf8();
    }
    calendar.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    use showtimes_db::{
        MIGRATOR,
        m::{Poster, Project, ProjectType, Server, ServerUser, User, UserPrivilege},
        servers, users,
    };

    use super::*;

    #[sqlx::test(migrator = "MIGRATOR")]
    async fn a_calendar_only_has_what_its_user_can_see(db: DatabaseShared) {
        let mut conn = db.acquire().await.unwrap();
        let mut user = User::new("alice".to_string(), None);
        users::save(&mut conn, &mut user).await.unwrap();
        let mut own = Server::new("Own", vec![ServerUser::new(user.id, UserPrivilege::Owner)]);
        servers::save(&mut conn, &mut own).await.unwrap();
        let mut other = Server::new("Other", vec![]);
        servers::save(&mut conn, &mut other).await.unwrap();
        for (title, server) in [("Mine; \\ yes,\nreally", &own), ("Secret", &other)] {
            let kind = ProjectType::Series;
            let roles = kind.kind().default_roles();
            let poster = Poster::default();
            let mut project =
                Project::new_with_poster_roles(title, kind, server.id, poster, roles).unwrap();
            for number in 1..=3 {
                project.add_progress_with_number(number);
            }
            project.progress[1].set_scheduled_at(Some("2126-01-02T03:04:05Z".parse().unwrap()));
            project.progress[2].set_scheduled_at(Some("2020-01-02T03:04:05Z".parse().unwrap()));
            projects::save(&mut conn, &mut project).await.unwrap();
        }

        let (key, new_key) = (APIKey::new(), APIKey::new());
        let read = async |key| create_calendar(&db, key, "https://ui.test/").await.unwrap();
        assert_eq!(read(key).await, None);
        calendars::save(&db, user.id, key).await.unwrap();
        let calendar = read(key).await.unwrap();
        // Not without a date, not an old one, and not of another server
        assert_eq!(calendar.matches("BEGIN:VEVENT").count(), 1, "{calendar}");
        assert!(
            calendar.contains("DTSTART:21260102T030405Z\r\n"),
            "{calendar}"
        );
        assert!(
            calendar.contains(r"SUMMARY:Mine\; \\ yes\,\nreally #2"),
            "{calendar}"
        );
        assert!(calendar.contains("URL:https://ui.test/dashboard/projects/"));

        calendars::save(&db, user.id, new_key).await.unwrap();
        assert_eq!(read(key).await, None);
        assert!(read(new_key).await.is_some());
        servers::delete(&mut conn, &[own.id]).await.unwrap();
        assert!(!read(new_key).await.unwrap().contains("BEGIN:VEVENT"));
        calendars::delete(&db, user.id).await.unwrap();
        assert_eq!(read(new_key).await, None);
    }

    #[test]
    fn long_lines_are_split() {
        let mut calendar = String::new();
        let text = format!("SUMMARY:a{}", "字幕".repeat(60));
        add_line(&mut calendar, &text);
        assert!(calendar.lines().all(|line| line.len() <= 75));
        assert_eq!(calendar.replace("\r\n ", "").trim_end(), text);
    }
}
