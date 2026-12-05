use std::sync::Arc;

use askama::Template;
use axum::extract::FromRef;
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Router, middleware};
use axum_extra::extract::cookie::Key;
use sqlx::PgPool;

use crate::auth::{self, LoginLimiter};

#[derive(Clone)]
pub struct AppState {
    // На этапе 0 из хендлеров не читается: пул нужен для экранов этапа 1.
    #[allow(dead_code)]
    pub pool: PgPool,
    pub key: Key,
    pub password: Arc<str>,
    pub limiter: Arc<LoginLimiter>,
}

impl AppState {
    pub fn new(pool: PgPool, session_secret: &str, password: &str) -> Self {
        Self {
            pool,
            key: Key::derive_from(session_secret.as_bytes()),
            password: Arc::from(password),
            limiter: Arc::new(LoginLimiter::default()),
        }
    }
}

impl FromRef<AppState> for Key {
    fn from_ref(state: &AppState) -> Self {
        state.key.clone()
    }
}

pub fn render<T: Template>(t: T) -> Response {
    match t.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            tracing::error!("template error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "template error").into_response()
        }
    }
}

pub fn router(state: AppState) -> Router {
    let protected = Router::new()
        .route("/", get(today))
        .route("/history", get(history))
        .route("/problems", get(problems))
        .route("/settings", get(settings))
        .route("/logout", post(auth::logout))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ));

    Router::new()
        .route("/healthz", get(healthz))
        .route("/login", get(auth::login_page).post(auth::login_submit))
        .route("/static/app.css", get(css))
        .route("/static/htmx.min.js", get(htmx))
        .merge(protected)
        .layer(middleware::from_fn(auth::csrf_guard))
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

const CSS: &str = include_str!("../static/app.css");
const HTMX: &str = include_str!("../static/htmx.min.js");

fn asset(body: &'static str, content_type: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

async fn css() -> Response {
    asset(CSS, "text/css; charset=utf-8")
}

async fn htmx() -> Response {
    asset(HTMX, "text/javascript; charset=utf-8")
}

#[derive(Template)]
#[template(path = "today.html")]
struct TodayPage {
    active: &'static str,
}

#[derive(Template)]
#[template(path = "stub.html")]
struct StubPage {
    active: &'static str,
    title: &'static str,
}

async fn today() -> Response {
    render(TodayPage { active: "today" })
}

async fn history() -> Response {
    render(StubPage {
        active: "history",
        title: "История",
    })
}

async fn problems() -> Response {
    render(StubPage {
        active: "problems",
        title: "Задачи",
    })
}

async fn settings() -> Response {
    render(StubPage {
        active: "settings",
        title: "Настройки",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const PASSWORD: &str = "correct horse";

    fn app() -> Router {
        let pool = PgPool::connect_lazy("postgres://unused@localhost/unused").unwrap();
        router(AppState::new(
            pool,
            "0123456789abcdef0123456789abcdef",
            PASSWORD,
        ))
    }

    async fn body(resp: Response) -> String {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn login_req(password: &str) -> Request<Body> {
        Request::post("/login")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::HOST, "localhost:8080")
            .header(header::ORIGIN, "http://localhost:8080")
            .body(Body::from(format!(
                "password={}",
                password.replace(' ', "+")
            )))
            .unwrap()
    }

    #[tokio::test]
    async fn healthz_without_auth() {
        let resp = app()
            .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body(resp).await, "ok");
    }

    #[tokio::test]
    async fn protected_redirects_to_login() {
        for path in ["/", "/history", "/problems", "/settings"] {
            let resp = app()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{path}");
            assert_eq!(resp.headers()[header::LOCATION], "/login");
        }
    }

    #[tokio::test]
    async fn htmx_request_gets_hx_redirect() {
        let resp = app()
            .oneshot(
                Request::get("/")
                    .header("hx-request", "true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.headers()["hx-redirect"], "/login");
    }

    #[tokio::test]
    async fn login_page_renders() {
        let resp = app()
            .oneshot(Request::get("/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(body(resp).await.contains("name=\"password\""));
    }

    #[tokio::test]
    async fn wrong_password_shows_error() {
        let resp = app().oneshot(login_req("nope")).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert!(resp.headers().get(header::SET_COOKIE).is_none());
        assert!(body(resp).await.contains("Неверный пароль"));
    }

    #[tokio::test]
    async fn rate_limited_after_failures() {
        let app = app();
        for _ in 0..auth::MAX_FAILURES {
            let resp = app.clone().oneshot(login_req("nope")).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        // Даже верный пароль отклоняется, пока действует блокировка.
        let resp = app.clone().oneshot(login_req(PASSWORD)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn correct_password_logs_in() {
        let app = app();
        let resp = app.clone().oneshot(login_req(PASSWORD)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(resp.headers()[header::LOCATION], "/");
        let set_cookie = resp.headers()[header::SET_COOKIE].to_str().unwrap();
        for attr in ["HttpOnly", "Secure", "SameSite=Lax", "Max-Age=7776000"] {
            assert!(set_cookie.contains(attr), "{attr} missing in {set_cookie}");
        }
        let cookie = set_cookie.split(';').next().unwrap().to_owned();

        let resp = app
            .clone()
            .oneshot(
                Request::get("/")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(body(resp).await.contains("Сегодня"));

        // Подделанная cookie не проходит.
        let forged = format!("{}x", cookie);
        let resp = app
            .oneshot(
                Request::get("/")
                    .header(header::COOKIE, forged)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn cross_origin_post_forbidden() {
        let req = Request::post("/login")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::HOST, "localhost:8080")
            .header(header::ORIGIN, "https://evil.example")
            .body(Body::from(format!(
                "password={}",
                PASSWORD.replace(' ', "+")
            )))
            .unwrap();
        let resp = app().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn post_behind_proxy_uses_forwarded_host() {
        let req = Request::post("/login")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::HOST, "10.0.0.5:8080")
            .header("x-forwarded-host", "dsa.up.railway.app")
            .header(header::ORIGIN, "https://dsa.up.railway.app")
            .body(Body::from(format!(
                "password={}",
                PASSWORD.replace(' ', "+")
            )))
            .unwrap();
        let resp = app().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn logout_clears_cookie() {
        let app = app();
        let resp = app.clone().oneshot(login_req(PASSWORD)).await.unwrap();
        let cookie = resp.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let resp = app
            .oneshot(
                Request::post("/logout")
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(resp.headers()[header::LOCATION], "/login");
        let set_cookie = resp.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(set_cookie.starts_with("session=;"), "{set_cookie}");
    }
}
