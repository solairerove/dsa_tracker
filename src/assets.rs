//! Статика, вшитая в бинарник. URL содержит хэш содержимого, поэтому после деплоя
//! браузер сразу берёт новую версию, а старую можно кэшировать навсегда.

use std::sync::LazyLock;

use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

const CSS: &str = include_str!("../static/app.css");
const HTMX: &str = include_str!("../static/htmx.min.js");

const CSS_TYPE: &str = "text/css; charset=utf-8";
const JS_TYPE: &str = "text/javascript; charset=utf-8";

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NO_CACHE: &str = "no-cache";

static CSS_URL: LazyLock<String> =
    LazyLock::new(|| format!("/static/app.{}.css", content_hash(CSS.as_bytes())));
static HTMX_URL: LazyLock<String> =
    LazyLock::new(|| format!("/static/htmx.{}.js", content_hash(HTMX.as_bytes())));

pub fn css_url() -> &'static str {
    &CSS_URL
}

pub fn htmx_url() -> &'static str {
    &HTMX_URL
}

/// Первые 10 hex-символов sha256.
fn content_hash(body: &[u8]) -> String {
    Sha256::digest(body)
        .iter()
        .take(5)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `GET /static/{file}`. Пути без хэша остаются для страниц, закэшированных до деплоя.
pub async fn serve(Path(file): Path<String>) -> Response {
    let hashed = |url: &str| url.strip_prefix("/static/") == Some(file.as_str());
    let (body, content_type, cache) = match file.as_str() {
        "app.css" => (CSS, CSS_TYPE, NO_CACHE),
        "htmx.min.js" => (HTMX, JS_TYPE, NO_CACHE),
        _ if hashed(css_url()) => (CSS, CSS_TYPE, IMMUTABLE),
        _ if hashed(htmx_url()) => (HTMX, JS_TYPE, IMMUTABLE),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, cache),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_short_stable_and_depends_on_content() {
        // sha256("abc") = ba7816bf8f01…
        assert_eq!(content_hash(b"abc"), "ba7816bf8f");
        assert_ne!(content_hash(b"a {}"), content_hash(b"a { }"));
    }
}
