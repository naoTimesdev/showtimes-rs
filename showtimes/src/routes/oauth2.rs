use axum::{
    extract::{Query, State},
    response::IntoResponse,
};
use serde::Deserialize;

use crate::state::SharedShowtimesState;

#[derive(Deserialize)]
pub struct DiscordAuthorizeQuery {
    redirect_url: String,
}

pub async fn oauth2_discord_authorize(
    State(state): State<SharedShowtimesState>,
    Query(DiscordAuthorizeQuery { redirect_url }): Query<DiscordAuthorizeQuery>,
) -> impl IntoResponse {
    let state_jack =
        showtimes_session::create_discord_session_state(&redirect_url, &state.jwt).unwrap();

    let scopes = ["identify", "email", "guilds", "guilds.members.read"];

    let query_params = [
        ("client_id", &state.config.discord.client_id),
        ("redirect_uri", &state.config.discord.redirect_url),
        ("response_type", &"code".to_string()),
        ("scope", &scopes.join(" ")),
        ("state", &state_jack),
        ("prompt", &"consent".to_string()),
    ];

    let discord_authorize =
        reqwest::Url::parse_with_params("https://discord.com/oauth2/authorize", query_params)
            .unwrap()
            .to_string();

    (
        axum::http::StatusCode::FOUND,
        [(axum::http::header::LOCATION, discord_authorize)],
    )
}
