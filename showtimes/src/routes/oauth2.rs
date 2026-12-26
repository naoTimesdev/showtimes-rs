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

    let discord_authorize = state
        .discord
        .authorize_url(&state.config.discord.redirect_url, &state_jack);

    (
        axum::http::StatusCode::FOUND,
        [(axum::http::header::LOCATION, discord_authorize)],
    )
}
