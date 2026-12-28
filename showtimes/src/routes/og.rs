//! The picture that chat apps show for a link to the embed of a server

use std::hash::{DefaultHasher, Hash, Hasher};

use ab_glyph::{Font, FontRef, ScaleFont, point};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use showtimes_db::{
    DatabaseShared,
    projects::{self, ProjectFilter},
    servers, sqlx,
};
use showtimes_i18n::{Language, t, tr};
use showtimes_shared::ulid::Ulid;
use tokio::sync::Semaphore;

use crate::state::SharedShowtimesState;

/// Everything that never changes. It has a palette, so a pixel is one byte, and
/// the shades of the text are added to that palette.
const CARD: &[u8] = include_bytes!("../../assets/og/card.png");
const REGULAR: &[u8] = include_bytes!("../../assets/og/xenon.ttf");
const BOLD: &[u8] = include_bytes!("../../assets/og/xenon-bold.ttf");
/// For what the other two do not have
const JAPANESE: &[u8] = include_bytes!("../../assets/og/mplus-bold.ttf");

/// The color of the card behind the text
const GROUND: [u8; 3] = [0x12, 0x12, 0x15];
/// From the ground to white
const SHADES: usize = 32;
/// How much of the card has no pattern
const MAX_WIDTH: f32 = 860.0;

/// Anyone can ask for these, so they may not take all the memory and processors
static DRAWING: Semaphore = Semaphore::const_new(2);

#[derive(serde::Deserialize)]
pub struct PreviewQuery {
    lang: Option<String>,
}

#[derive(Hash)]
struct Preview {
    name: String,
    /// Projects with anything that is not released
    debts: i64,
    total: i64,
}

impl Preview {
    /// Something else as soon as the picture is, also after an update of the server
    fn etag(&self, lang: Language) -> String {
        let mut hasher = DefaultHasher::new();
        (self, lang, env!("GIT_COMMIT")).hash(&mut hasher);
        format!("\"{:016x}\"", hasher.finish())
    }
}

async fn find_preview(db: &DatabaseShared, id: &str) -> sqlx::Result<Option<Preview>> {
    let Ok(id) = Ulid::from_string(id) else {
        return Ok(None);
    };
    let Some(server) = servers::find_by_ids(db, &[id]).await?.pop() else {
        return Ok(None);
    };
    let filter = ProjectFilter {
        servers: Some(vec![id]),
        ..Default::default()
    };
    let stats = projects::stats(db, &filter).await?;
    Ok(Some(Preview {
        name: server.name,
        debts: stats.total - stats.finished,
        total: stats.total,
    }))
}

pub async fn server_preview(
    Path(id): Path<String>,
    Query(query): Query<PreviewQuery>,
    State(state): State<SharedShowtimesState>,
    headers: HeaderMap,
) -> Response {
    let preview = match find_preview(&state.db, &id).await {
        Ok(Some(preview)) => preview,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(err) => {
            tracing::error!("Failed to look up a link preview: {err:?}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    let lang = Language::from_code(query.lang.as_deref().unwrap_or_default());
    let etag = preview.etag(lang);
    let caching = [
        (header::CACHE_CONTROL, "public, max-age=600".to_string()),
        (header::ETAG, etag.clone()),
    ];
    let known = headers.get(header::IF_NONE_MATCH);
    if known.is_some_and(|v| v.to_str().is_ok_and(|v| v.contains(&etag))) {
        return (StatusCode::NOT_MODIFIED, caching).into_response();
    }

    let _permit = DRAWING.acquire().await;
    match tokio::task::spawn_blocking(move || draw(&preview, lang)).await {
        Ok(Ok(image)) => (caching, [(header::CONTENT_TYPE, "image/png")], image).into_response(),
        err => {
            tracing::error!("Failed to draw a link preview: {err:?}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// A font, and the one to use for what it does not have
struct Fonts<'a>(&'a FontRef<'a>, &'a FontRef<'a>);

impl Fonts<'_> {
    fn find(&self, c: char) -> Option<&FontRef<'_>> {
        [self.0, self.1].into_iter().find(|f| f.glyph_id(c).0 != 0)
    }

    fn width(&self, text: &str, size: f32) -> f32 {
        text.chars()
            .filter_map(|c| Some((c, self.find(c)?.as_scaled(size))))
            .map(|(c, font)| font.h_advance(font.glyph_id(c)))
            .sum()
    }

    /// Smaller until it fits, and cut off if that would be too small
    fn fit(&self, name: &str) -> (String, f32) {
        // Emoji for example would only leave a gap
        let name: String = name.chars().filter(|c| self.find(*c).is_some()).collect();
        let name = name.trim();
        let size = (64.0 * MAX_WIDTH / self.width(name, 64.0).max(1.0)).clamp(36.0, 64.0);
        if self.width(name, size) <= MAX_WIDTH + 1.0 {
            return (name.to_string(), size);
        }

        let mut left = MAX_WIDTH - self.width("…", size);
        let short: String = name
            .chars()
            .take_while(|c| {
                left -= self.width(c.encode_utf8(&mut [0; 4]), size);
                left >= 0.0
            })
            .collect();
        (format!("{}…", short.trim_end()), size)
    }
}

struct Canvas {
    pixels: Vec<u8>,
    width: usize,
    /// Where the shades of the text start in the palette
    shades: usize,
}

impl Canvas {
    /// Returns where the text ends
    fn text(
        &mut self,
        fonts: &Fonts,
        text: &str,
        size: f32,
        start: (f32, f32),
        strength: f32,
    ) -> f32 {
        let (mut x, y) = start;
        for c in text.chars() {
            let Some(font) = fonts.find(c).map(|f| f.as_scaled(size)) else {
                continue;
            };
            let mut glyph = font.scaled_glyph(c);
            glyph.position = point(x, y);
            x += font.h_advance(glyph.id);

            let Some(outline) = font.outline_glyph(glyph) else {
                continue;
            };
            let corner = outline.px_bounds().min;
            outline.draw(|dx, dy, coverage| {
                let shade = (coverage.min(1.0) * strength * (SHADES - 1) as f32).round() as usize;
                let (px, py) = (
                    corner.x as usize + dx as usize,
                    corner.y as usize + dy as usize,
                );
                if shade > 0
                    && px < self.width
                    && let Some(pixel) = self.pixels.get_mut(py * self.width + px)
                {
                    // Letters can overlap, and the background is always lower
                    *pixel = (*pixel).max((self.shades + shade) as u8);
                }
            });
        }
        x
    }
}

fn draw(preview: &Preview, lang: Language) -> color_eyre::Result<Vec<u8>> {
    let mut card = png::Decoder::new(std::io::Cursor::new(CARD)).read_info()?;
    let (width, height) = card.info().size();
    let mut palette = card.info().palette.as_deref().unwrap_or_default().to_vec();
    let mut canvas = Canvas {
        pixels: vec![0; width as usize * height as usize],
        width: width as usize,
        shades: palette.len() / 3,
    };
    card.next_frame(&mut canvas.pixels)?;
    for shade in 0..SHADES {
        let mix = |from: u8| from + (usize::from(255 - from) * shade / (SHADES - 1)) as u8;
        palette.extend(GROUND.map(mix));
    }

    let japanese = FontRef::try_from_slice(JAPANESE)?;
    let regular = FontRef::try_from_slice(REGULAR)?;
    let bold = FontRef::try_from_slice(BOLD)?;
    let (regular, bold) = (Fonts(&regular, &japanese), Fonts(&bold, &japanese));
    let middle = width as f32 / 2.0;

    let (name, size) = bold.fit(&preview.name);
    let x = middle - bold.width(&name, size) / 2.0;
    canvas.text(&bold, &name, size, (x, 412.0), 1.0);

    let lines = [
        ("preview-debts", "preview-no-debts", preview.debts, 480.0),
        (
            "preview-projects",
            "preview-no-projects",
            preview.total,
            526.0,
        ),
    ];
    for (some, none, count, y) in lines {
        let line = match count {
            0 => t(none, Some(lang)),
            _ => tr(some, Some(lang), &[("count", count.to_string())]),
        };
        // Every second part is between two *
        let styles = [(&regular, 0.72), (&bold, 1.0)];
        let parts = || line.split('*').zip(styles.into_iter().cycle());
        let width: f32 = parts().map(|(text, (f, _))| f.width(text, 30.0)).sum();
        let mut x = middle - width / 2.0;
        for (text, (fonts, strength)) in parts() {
            x = canvas.text(fonts, text, 30.0, (x, y), strength);
        }
    }

    let mut image = Vec::new();
    let mut encoder = png::Encoder::new(&mut image, width, height);
    encoder.set_color(png::ColorType::Indexed);
    encoder.set_palette(palette);
    encoder.set_filter(png::Filter::NoFilter);
    encoder.write_header()?.write_image_data(&canvas.pixels)?;
    Ok(image)
}

#[cfg(test)]
mod tests {
    use showtimes_db::{
        MIGRATOR,
        m::{Poster, Project, ProjectType, Server},
    };

    use super::*;

    #[sqlx::test(migrator = "MIGRATOR")]
    async fn a_preview_counts_projects_that_are_not_done(db: DatabaseShared) {
        let mut conn = db.acquire().await.unwrap();
        let mut server = Server::new("Contoh Fansub", vec![]);
        servers::save(&mut conn, &mut server).await.unwrap();
        for finished in [vec![true, true], vec![true, false], vec![]] {
            let kind = ProjectType::Series;
            let roles = kind.kind().default_roles();
            let poster = Poster::default();
            let mut project =
                Project::new_with_poster_roles("Project", kind, server.id, poster, roles).unwrap();
            for (number, finished) in (1..).zip(finished) {
                project.add_progress_with_number(number);
                project.progress.last_mut().unwrap().set_finished(finished);
            }
            projects::save(&mut conn, &mut project).await.unwrap();
        }

        let found = find_preview(&db, &server.id.to_string()).await.unwrap();
        let found = found.unwrap();
        assert_eq!(found.name, "Contoh Fansub");
        assert_eq!((found.debts, found.total), (1, 3));

        // Caches only get a new picture if anything on it is different
        let etag = found.etag(Language::Id);
        let again = find_preview(&db, &server.id.to_string()).await.unwrap();
        assert_eq!(etag, again.unwrap().etag(Language::Id));
        assert_ne!(etag, found.etag(Language::En));
        let released = Preview { debts: 0, ..found };
        assert_ne!(etag, released.etag(Language::Id));

        for unknown in [Ulid::default().to_string().as_str(), "1234567890", "é"] {
            assert!(find_preview(&db, unknown).await.unwrap().is_none());
        }
    }

    #[test]
    fn any_name_can_be_drawn() {
        let long = "Fansub ".repeat(500);
        for name in ["", "Contoh Fansub", "字幕組", "🎬", "a\n\0b", &long] {
            let preview = Preview {
                name: name.to_string(),
                debts: 0,
                total: i64::MAX,
            };
            let image = draw(&preview, Language::Id).unwrap();
            let decoder = png::Decoder::new(std::io::Cursor::new(image));
            let info = decoder.read_info().unwrap();
            assert_eq!(info.info().size(), (1280, 720), "{name}");
        }
    }

    #[test]
    fn every_language_is_complete_and_can_be_drawn() {
        let regular = FontRef::try_from_slice(REGULAR).unwrap();
        let japanese = FontRef::try_from_slice(JAPANESE).unwrap();
        let fonts = Fonts(&regular, &japanese);
        let count = [("count", "3".to_string())];

        for code in ["id", "en", "ja", "jv", "su", "ms", "ms-Arab"] {
            let lang = Language::from_code(code);
            assert!(code.starts_with(&lang.code()[..2]), "{code}");
            for id in ["debts", "no-debts", "projects", "no-projects"] {
                let line = tr(&format!("preview-{id}"), Some(lang), &count);
                assert_eq!(line.contains('3'), !id.starts_with("no-"), "{line}");
                assert!(line.chars().all(|c| fonts.find(c).is_some()), "{line}");
                // Only Indonesian and Javanese have the same words
                let same = line == tr(&format!("preview-{id}"), Some(Language::Id), &count);
                assert!(!same || ["id", "jv"].contains(&code), "{code}: {line}");
            }
        }
    }

    #[test]
    fn a_long_name_is_cut_to_fit() {
        let bold = FontRef::try_from_slice(BOLD).unwrap();
        let japanese = FontRef::try_from_slice(JAPANESE).unwrap();
        let fonts = Fonts(&bold, &japanese);

        assert_eq!(fonts.fit(" Contoh 🎬 "), ("Contoh".to_string(), 64.0));
        for name in ["Fansub ".repeat(20), "字幕組".repeat(20)] {
            let (short, size) = fonts.fit(&name);
            assert!(short.ends_with('…'));
            assert!(fonts.width(&short, size) <= MAX_WIDTH);
        }
    }
}
