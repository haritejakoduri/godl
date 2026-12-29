//! What the page can ask of the TV.

use std::{collections::HashMap, sync::Arc};

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;

use super::Daemon;
use crate::{
    cast::{Order, Wish},
    webui::{Input, OrStatus, Player, Reply, json as answer},
};

#[derive(Clone)]
struct Web {
    d: Arc<Daemon>,
    player: Arc<Player>,
}

type This = State<Web>;

pub(super) fn routes(d: Arc<Daemon>, player: Arc<Player>) -> Router {
    Router::new()
        .route("/api/cast", post(start).delete(stop))
        .route("/api/cast/tvs", get(tvs))
        .route("/api/cast/do", post(order))
        .with_state(Web { d, player })
}

async fn tvs(State(w): This) -> Reply {
    let (tvs, searching) = w.d.cast.tvs();
    Ok(answer(json!({ "tvs": tvs, "searching": searching })))
}

#[derive(Deserialize)]
struct Start {
    tv: String,
    /// What the player has open; without it, what's on another TV.
    #[serde(default)]
    session: String,
    #[serde(flatten)]
    wish: Wish,
}

async fn start(State(w): This, Input(s): Input<Start>) -> Reply {
    let dir = w.d.data_dir.join("tv");
    let done = if s.session.is_empty() {
        w.d.cast.take_to(&s.tv, dir).await
    } else {
        let what = w.player.showing(&s.session).await?;
        w.d.cast.start(&s.tv, what, s.wish, dir).await
    };
    done.or_status(StatusCode::CONFLICT)?;
    Ok(answer(json!({ "cast": w.d.cast.showed() })))
}

async fn order(State(w): This, Input(o): Input<HashMap<String, serde_json::Value>>) -> Reply {
    let order: Order = serde_json::from_value(serde_json::to_value(o).unwrap_or_default()).or_status(StatusCode::BAD_REQUEST)?;
    w.d.cast.order(order).await.or_status(StatusCode::BAD_GATEWAY)?;
    Ok(answer(json!({ "cast": w.d.cast.showed() })))
}

/// Ends it, and says where it was, to go on from here.
async fn stop(State(w): This) -> Reply {
    Ok(answer(json!({ "was": w.d.cast.stop().await })))
}
