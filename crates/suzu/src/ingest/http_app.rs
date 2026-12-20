//! Static web app router (`/app/*`), completely separate from `/api/v1/*`.
//! Can be disabled via `suzu serve --no-ui`.

use axum::Router;
use axum::http::header;
use axum::response::{Html, IntoResponse, Redirect};
use axum::routing::get;

const INDEX_HTML: &str = include_str!("../../ui/index.html");
const APP_JS: &str = include_str!("../../ui/app.js");
const STYLE_CSS: &str = include_str!("../../ui/style.css");
const MASCOT_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/suzu-mascot.png"));

pub fn router() -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::temporary("/app/") }))
        .route("/app", get(|| async { Redirect::permanent("/app/") }))
        .route("/app/", get(|| async { Html(INDEX_HTML) }))
        .route(
            "/app/app.js",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "application/javascript; charset=utf-8",
                    )],
                    APP_JS,
                )
            }),
        )
        .route(
            "/app/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    STYLE_CSS,
                )
            }),
        )
        .route(
            "/app/suzu.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png")], MASCOT_PNG) }),
        )
}

pub fn favicon_only() -> Router {
    Router::new().route(
        "/favicon.ico",
        get(|| async { ([(header::CONTENT_TYPE, "image/png")], MASCOT_PNG).into_response() }),
    )
}
