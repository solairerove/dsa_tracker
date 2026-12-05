//! Вход по одному паролю (SPEC §10): подписанная cookie-сессия, rate limit, CSRF-проверка Origin.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use askama::Template;
use axum::Form;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::{Cookie, SameSite, SignedCookieJar};
use serde::Deserialize;
use subtle::ConstantTimeEq;

use crate::web::{AppState, render};

pub const SESSION_COOKIE: &str = "session";
pub const SESSION_DAYS: u64 = 90;
const SESSION_TTL: Duration = Duration::from_secs(SESSION_DAYS * 24 * 60 * 60);

pub const MAX_FAILURES: usize = 5;
pub const FAILURE_WINDOW: Duration = Duration::from_secs(60);

// ---------- сессия ----------

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Значение cookie: `v1.<unix-время истечения>`. Подлинность обеспечивает подпись (HMAC).
pub fn session_value(now_unix: u64) -> String {
    format!("v1.{}", now_unix + SESSION_TTL.as_secs())
}

pub fn session_valid(value: &str, now_unix: u64) -> bool {
    value
        .strip_prefix("v1.")
        .and_then(|exp| exp.parse::<u64>().ok())
        .is_some_and(|exp| exp > now_unix)
}

fn session_cookie(value: String) -> Cookie<'static> {
    Cookie::build((SESSION_COOKIE, value))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(SameSite::Lax)
        .max_age(time::Duration::days(SESSION_DAYS as i64))
        .build()
}

pub fn is_authenticated(jar: &SignedCookieJar) -> bool {
    jar.get(SESSION_COOKIE)
        .is_some_and(|c| session_valid(c.value(), unix_now()))
}

pub fn password_matches(given: &str, expected: &str) -> bool {
    given.as_bytes().ct_eq(expected.as_bytes()).into()
}

// ---------- rate limit ----------

/// Глобальный счётчик неудачных входов за скользящее окно (пользователь один).
#[derive(Default)]
pub struct LoginLimiter {
    failures: Mutex<VecDeque<Instant>>,
}

impl LoginLimiter {
    fn prune(q: &mut VecDeque<Instant>, now: Instant) {
        while q
            .front()
            .is_some_and(|t| now.duration_since(*t) >= FAILURE_WINDOW)
        {
            q.pop_front();
        }
    }

    pub fn is_blocked(&self, now: Instant) -> bool {
        let mut q = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune(&mut q, now);
        q.len() >= MAX_FAILURES
    }

    pub fn record_failure(&self, now: Instant) {
        let mut q = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune(&mut q, now);
        q.push_back(now);
    }

    pub fn reset(&self) {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

// ---------- обработчики ----------

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage<'a> {
    active: &'static str,
    error: Option<&'a str>,
}

#[derive(Deserialize)]
pub struct LoginForm {
    password: String,
}

pub async fn login_page(jar: SignedCookieJar) -> Response {
    if is_authenticated(&jar) {
        return Redirect::to("/").into_response();
    }
    render(LoginPage {
        active: "",
        error: None,
    })
}

pub async fn login_submit(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Form(form): Form<LoginForm>,
) -> Response {
    let now = Instant::now();
    if state.limiter.is_blocked(now) {
        tracing::warn!("login rate limited");
        let page = render(LoginPage {
            active: "",
            error: Some("Слишком много попыток. Подождите минуту."),
        });
        return (StatusCode::TOO_MANY_REQUESTS, page).into_response();
    }

    if password_matches(&form.password, &state.password) {
        state.limiter.reset();
        let jar = jar.add(session_cookie(session_value(unix_now())));
        return (jar, Redirect::to("/")).into_response();
    }

    state.limiter.record_failure(now);
    tracing::warn!("login failed");
    let page = render(LoginPage {
        active: "",
        error: Some("Неверный пароль"),
    });
    (StatusCode::UNAUTHORIZED, page).into_response()
}

pub async fn logout(jar: SignedCookieJar) -> Response {
    let jar = jar.remove(Cookie::build(SESSION_COOKIE).path("/"));
    (jar, Redirect::to("/login")).into_response()
}

// ---------- middleware ----------

/// Пускает дальше только с действующей сессией, иначе — на /login.
pub async fn require_auth(jar: SignedCookieJar, req: Request, next: Next) -> Response {
    if is_authenticated(&jar) {
        return next.run(req).await;
    }
    if req.headers().contains_key("hx-request") {
        let mut resp = StatusCode::OK.into_response();
        resp.headers_mut()
            .insert("hx-redirect", HeaderValue::from_static("/login"));
        return resp;
    }
    Redirect::to("/login").into_response()
}

/// CSRF (SPEC §10): кроме SameSite=Lax, у небезопасных запросов с заголовком Origin его хост
/// должен совпадать с X-Forwarded-Host (за прокси Railway), а если его нет — с Host.
pub async fn csrf_guard(req: Request, next: Next) -> Response {
    let safe = matches!(
        *req.method(),
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
    );
    if safe || origin_allowed(req.headers()) {
        return next.run(req).await;
    }
    tracing::warn!("csrf: origin mismatch");
    (StatusCode::FORBIDDEN, "Forbidden: cross-origin request").into_response()
}

pub fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true; // нет Origin — полагаемся на SameSite
    };
    let Some(origin_host) = origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://"))
        .map(|(_, rest)| rest.trim_end_matches('/'))
    else {
        return false; // "null" и прочее непонятное
    };

    let header_str = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    let expected = header_str("x-forwarded-host")
        .and_then(|v| v.split(',').next())
        .or_else(|| header_str(header::HOST.as_str()))
        .map(str::trim);

    expected.is_some_and(|h| !h.is_empty() && h.eq_ignore_ascii_case(origin_host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_round_trip_and_expiry() {
        let now = 1_000_000;
        let v = session_value(now);
        assert!(session_valid(&v, now));
        assert!(session_valid(&v, now + SESSION_TTL.as_secs() - 1));
        assert!(!session_valid(&v, now + SESSION_TTL.as_secs()));
        assert!(!session_valid("garbage", now));
        assert!(!session_valid("v1.abc", now));
    }

    #[test]
    fn password_compare() {
        assert!(password_matches("secret", "secret"));
        assert!(!password_matches("secreT", "secret"));
        assert!(!password_matches("secret1", "secret"));
        assert!(!password_matches("", "secret"));
    }

    #[test]
    fn limiter_blocks_after_max_failures_and_recovers() {
        let l = LoginLimiter::default();
        let t0 = Instant::now();
        for i in 0..MAX_FAILURES {
            assert!(!l.is_blocked(t0), "blocked too early at {i}");
            l.record_failure(t0);
        }
        assert!(l.is_blocked(t0));
        assert!(l.is_blocked(t0 + FAILURE_WINDOW - Duration::from_millis(1)));
        assert!(!l.is_blocked(t0 + FAILURE_WINDOW));
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_static(v));
        }
        h
    }

    #[test]
    fn origin_matches_host() {
        assert!(origin_allowed(&headers(&[
            ("origin", "http://localhost:8080"),
            ("host", "localhost:8080"),
        ])));
    }

    #[test]
    fn foreign_origin_rejected() {
        assert!(!origin_allowed(&headers(&[
            ("origin", "https://evil.example"),
            ("host", "localhost:8080"),
        ])));
        assert!(!origin_allowed(&headers(&[
            ("origin", "null"),
            ("host", "localhost:8080"),
        ])));
    }

    #[test]
    fn origin_matches_forwarded_host_behind_proxy() {
        assert!(origin_allowed(&headers(&[
            ("origin", "https://dsa.up.railway.app"),
            ("host", "10.0.0.5:8080"),
            ("x-forwarded-host", "dsa.up.railway.app"),
        ])));
    }

    #[test]
    fn forwarded_host_takes_precedence_over_host() {
        assert!(!origin_allowed(&headers(&[
            ("origin", "http://10.0.0.5:8080"),
            ("host", "10.0.0.5:8080"),
            ("x-forwarded-host", "dsa.up.railway.app"),
        ])));
    }

    #[test]
    fn no_origin_allowed() {
        assert!(origin_allowed(&headers(&[("host", "localhost:8080")])));
    }
}
