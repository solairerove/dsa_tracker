//! Статика, вшитая в бинарник. URL содержит хэш содержимого, поэтому после деплоя
//! браузер сразу берёт новую версию, а старую можно кэшировать навсегда.

use std::sync::LazyLock;

use axum::extract::Path;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

const CSS: &str = include_str!("../static/app.css");
const HTMX: &str = include_str!("../static/htmx.min.js");

const FAVICON: &str = include_str!("../static/favicon.svg");
/// Сгенерирован `tools/make_icons.py`.
const TOUCH_ICON: &[u8] = include_bytes!("../static/apple-touch-icon.png");

const SVG_TYPE: &str = "image/svg+xml";
const PNG_TYPE: &str = "image/png";
const CSS_TYPE: &str = "text/css; charset=utf-8";
const JS_TYPE: &str = "text/javascript; charset=utf-8";

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NO_CACHE: &str = "no-cache";

static CSS_URL: LazyLock<String> =
    LazyLock::new(|| format!("/static/app.{}.css", content_hash(CSS.as_bytes())));
static HTMX_URL: LazyLock<String> =
    LazyLock::new(|| format!("/static/htmx.{}.js", content_hash(HTMX.as_bytes())));

static FAVICON_URL: LazyLock<String> =
    LazyLock::new(|| format!("/static/favicon.{}.svg", content_hash(FAVICON.as_bytes())));
static TOUCH_ICON_URL: LazyLock<String> =
    LazyLock::new(|| format!("/static/apple-touch-icon.{}.png", content_hash(TOUCH_ICON)));

pub fn favicon_url() -> &'static str {
    &FAVICON_URL
}

pub fn touch_icon_url() -> &'static str {
    &TOUCH_ICON_URL
}

/// `GET /favicon.ico` — браузеры просят его сами. `no-cache`: адрес с хэшем меняется.
pub async fn favicon_ico() -> Response {
    (
        StatusCode::MOVED_PERMANENTLY,
        [
            (header::LOCATION, favicon_url()),
            (header::CACHE_CONTROL, NO_CACHE),
        ],
    )
        .into_response()
}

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
        "app.css" => (CSS.as_bytes(), CSS_TYPE, NO_CACHE),
        "htmx.min.js" => (HTMX.as_bytes(), JS_TYPE, NO_CACHE),
        _ if hashed(css_url()) => (CSS.as_bytes(), CSS_TYPE, IMMUTABLE),
        _ if hashed(htmx_url()) => (HTMX.as_bytes(), JS_TYPE, IMMUTABLE),
        _ if hashed(favicon_url()) => (FAVICON.as_bytes(), SVG_TYPE, IMMUTABLE),
        _ if hashed(touch_icon_url()) => (TOUCH_ICON, PNG_TYPE, IMMUTABLE),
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
