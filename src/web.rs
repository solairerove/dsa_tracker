use std::sync::Arc;

use askama::Template;
use axum::extract::{DefaultBodyLimit, FromRef, Multipart, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json};
use axum::{Router, middleware};
use axum_extra::extract::cookie::Key;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use sqlx::PgPool;

use crate::auth::{self, LoginLimiter};
use dsa_tracker::domain::clock::today_in;
use dsa_tracker::domain::queue::{TodayView, build_today, grade_name};
use dsa_tracker::domain::schedule::{Difficulty, Grade, Help};
use dsa_tracker::import::{self, ImportError, ImportPlan};
use dsa_tracker::repo::{
    self, AppSettings, NewAttempt, NewProblem, PatternRow, ProblemState, load_problem_states,
    load_settings,
};
use time::Date;
use time::macros::format_description;

/// Источник текущего момента; в тестах подменяется.
pub type Clock = Arc<dyn Fn() -> jiff::Timestamp + Send + Sync>;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub key: Key,
    pub password: Arc<str>,
    pub limiter: Arc<LoginLimiter>,
    pub clock: Clock,
}

impl AppState {
    pub fn new(pool: PgPool, session_secret: &str, password: &str) -> Self {
        Self {
            pool,
            key: Key::derive_from(session_secret.as_bytes()),
            password: Arc::from(password),
            limiter: Arc::new(LoginLimiter::default()),
            clock: Arc::new(jiff::Timestamp::now),
        }
    }

    #[cfg(test)]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    fn today(&self, settings: &AppSettings) -> Result<Date, String> {
        today_in(&settings.timezone, (self.clock)())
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
        .route("/attempts", post(post_attempt))
        .route("/attempts/new", get(attempt_new))
        .route("/attempts/{id}/delete", post(delete_attempt))
        .route("/api/problems/{n}", get(api_problem))
        .route("/history", get(history))
        .route("/problems", get(problems))
        .route("/settings", get(settings))
        .route(
            "/import/preview",
            post(import_preview).layer(DefaultBodyLimit::max(IMPORT_LIMIT)),
        )
        .route(
            "/import",
            post(import_apply).layer(DefaultBodyLimit::max(IMPORT_LIMIT)),
        )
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

/// Всплывающее сообщение внизу экрана.
struct Toast {
    text: String,
    error: bool,
    /// Если задано — кнопка «Отменить» для этой попытки.
    undo_id: Option<i64>,
}

/// Блок очереди целиком + тост (общий контекст для страницы и htmx-фрагмента).
struct QueueCtx {
    view: TodayView,
    today: String,
    toast: Option<Toast>,
    /// Тост отдаётся OOB-свопом (в htmx-ответе).
    oob: bool,
}

#[derive(Template)]
#[template(path = "today.html")]
struct TodayPage {
    active: &'static str,
    q: QueueCtx,
}

#[derive(Template)]
#[template(path = "queue_fragment.html")]
struct QueueFragment {
    q: QueueCtx,
}

/// Поля формы попытки (строка очереди и форма «+»). Всё строками: ошибки разбора
/// показываем сообщением, а не отказом экстрактора.
#[derive(serde::Deserialize, Default, Clone)]
#[serde(default)]
struct AttemptForm {
    problem: String,
    minutes: String,
    help: String,
    note: String,
    solved_on: String,
    title: String,
    difficulty: String,
    pattern_id: String,
}

impl AttemptForm {
    fn diff_is(&self, v: &str) -> bool {
        self.difficulty == v
    }
    fn pat_is(&self, id: &i32) -> bool {
        self.pattern_id == id.to_string()
    }
}

#[derive(Template)]
#[template(path = "attempt_new.html")]
struct AttemptNewPage {
    active: &'static str,
    patterns: Vec<PatternRow>,
    form: AttemptForm,
    today: String,
    error: Option<String>,
}
#[derive(Template)]
#[template(path = "stub.html")]
struct StubPage {
    active: &'static str,
    title: &'static str,
}

/// Ошибка обработчика: понятная пользователю или внутренняя (500).
enum Fail {
    Invalid(String),
    Internal(String),
}

impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Self::Internal(e.to_string())
    }
}

impl From<String> for Fail {
    fn from(e: String) -> Self {
        Self::Internal(e)
    }
}

fn internal(msg: &str) -> Response {
    tracing::error!("{msg}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Ошибка сервера").into_response()
}

fn is_htmx(headers: &HeaderMap) -> bool {
    headers.contains_key("hx-request")
}

/// Оценка и интервал попытки по её id.
fn find_step(states: &[ProblemState], attempt_id: i64) -> Option<(Grade, i32)> {
    states.iter().find_map(|p| {
        let i = p.attempts.iter().position(|a| a.id == attempt_id)?;
        Some((p.steps[i].grade, p.steps[i].interval))
    })
}

fn saved_toast(states: &[ProblemState], attempt_id: i64) -> Option<Toast> {
    let (grade, interval) = find_step(states, attempt_id)?;
    Some(Toast {
        text: format!(
            "Записано: {}, повтор через {interval} дн",
            grade_name(grade)
        ),
        error: false,
        undo_id: Some(attempt_id),
    })
}

fn message(text: impl Into<String>, error: bool) -> Option<Toast> {
    Some(Toast {
        text: text.into(),
        error,
        undo_id: None,
    })
}

/// Собирает очередь. `toast` получает состояния — чтобы найти оценку записанной попытки.
async fn queue_ctx(
    state: &AppState,
    oob: bool,
    toast: impl FnOnce(&[ProblemState]) -> Option<Toast>,
) -> Result<QueueCtx, Fail> {
    let settings = load_settings(&state.pool).await?;
    let today = state.today(&settings)?;
    let states = load_problem_states(&state.pool, &settings.schedule).await?;
    let toast = toast(&states);
    Ok(QueueCtx {
        view: build_today(&states, today, &settings),
        today: today.to_string(),
        toast,
        oob,
    })
}

#[derive(serde::Deserialize)]
struct TodayQuery {
    saved: Option<i64>,
}

async fn today(State(state): State<AppState>, Query(q): Query<TodayQuery>) -> Response {
    let ctx = queue_ctx(&state, false, |states| {
        q.saved.and_then(|id| saved_toast(states, id))
    })
    .await;
    match ctx {
        Ok(q) => render(TodayPage { active: "today", q }),
        Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
    }
}

const DATE_FORMAT: &[time::format_description::BorrowedFormatItem<'static>] =
    format_description!("[year]-[month]-[day]");

/// Разобранная и проверенная попытка (без обращения к БД).
#[derive(Debug, PartialEq)]
struct ParsedAttempt {
    number: i32,
    minutes: i32,
    help: Help,
    note: Option<String>,
    solved_on: Date,
}

/// Браузер шлёт переводы строк как CRLF; храним LF.
fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

fn parse_attempt(form: &AttemptForm, today: Date) -> Result<ParsedAttempt, String> {
    let number = form
        .problem
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or("Номер задачи — целое число от 1")?;
    let minutes = form
        .minutes
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|m| *m >= 0)
        .ok_or("Минуты — целое число, 0 или больше")?;
    let help = match form.help.as_str() {
        "None" => Help::None,
        "Notes" => Help::Notes,
        "Solution" => Help::Solution,
        _ => return Err("Выберите результат: Сам, По заметкам или Подсмотрел".into()),
    };
    let solved_on = match form.solved_on.trim() {
        "" => today,
        s => Date::parse(s, DATE_FORMAT).map_err(|_| "Дата — в формате ГГГГ-ММ-ДД")?,
    };
    let note = Some(normalize_newlines(&form.note).trim().to_owned()).filter(|n| !n.is_empty());
    Ok(ParsedAttempt {
        number,
        minutes,
        help,
        note,
        solved_on,
    })
}

/// Поля новой задачи: название, сложность, паттерн (должен существовать).
fn parse_new_problem(
    form: &AttemptForm,
    number: i32,
    patterns: &[PatternRow],
) -> Result<NewProblem, String> {
    let title = form.title.trim();
    if title.is_empty() {
        return Err("Новая задача: укажите название".into());
    }
    if title.chars().count() > 200 {
        return Err("Название слишком длинное (до 200 символов)".into());
    }
    let difficulty = match form.difficulty.as_str() {
        "Easy" => Difficulty::Easy,
        "Medium" => Difficulty::Medium,
        "Hard" => Difficulty::Hard,
        _ => return Err("Новая задача: выберите сложность".into()),
    };
    let pattern_id = form
        .pattern_id
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|id| patterns.iter().any(|p| p.id == *id))
        .ok_or("Новая задача: выберите паттерн")?;
    Ok(NewProblem {
        number,
        title: title.to_owned(),
        difficulty,
        pattern_id,
    })
}

/// Проверяет форму и записывает попытку (и новую задачу, если её нет). Возвращает id попытки.
async fn save_attempt(state: &AppState, form: &AttemptForm) -> Result<i64, Fail> {
    let settings = load_settings(&state.pool).await?;
    let today = state.today(&settings)?;
    let p = parse_attempt(form, today).map_err(Fail::Invalid)?;
    let attempt = NewAttempt {
        problem: p.number,
        solved_on: p.solved_on,
        minutes: p.minutes,
        help: p.help,
        note: p.note,
    };
    if repo::get_problem(&state.pool, p.number).await?.is_some() {
        return Ok(repo::insert_attempt(&state.pool, &attempt).await?);
    }
    let patterns = repo::list_patterns(&state.pool).await?;
    let problem = parse_new_problem(form, p.number, &patterns).map_err(Fail::Invalid)?;
    match repo::create_problem_with_attempt(&state.pool, &problem, &attempt).await {
        Ok(id) => Ok(id),
        // Гонка: задачу успели создать между проверкой и вставкой.
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(Fail::Invalid(
            "Задача с таким номером уже существует, повторите отправку".into(),
        )),
        Err(e) => Err(e.into()),
    }
}

async fn htmx_queue(state: &AppState, toast: Option<Toast>) -> Response {
    match queue_ctx(state, true, |_| toast).await {
        Ok(q) => render(QueueFragment { q }),
        Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
    }
}

async fn render_new_form(
    state: &AppState,
    form: AttemptForm,
    error: Option<String>,
    status: StatusCode,
) -> Response {
    let settings = match load_settings(&state.pool).await {
        Ok(s) => s,
        Err(e) => return internal(&e.to_string()),
    };
    let today = match state.today(&settings) {
        Ok(t) => t,
        Err(e) => return internal(&e),
    };
    let patterns = match repo::list_patterns(&state.pool).await {
        Ok(p) => p,
        Err(e) => return internal(&e.to_string()),
    };
    let mut resp = render(AttemptNewPage {
        active: "today",
        patterns,
        form,
        today: today.to_string(),
        error,
    });
    *resp.status_mut() = status;
    resp
}

async fn attempt_new(State(state): State<AppState>) -> Response {
    render_new_form(&state, AttemptForm::default(), None, StatusCode::OK).await
}

async fn post_attempt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<AttemptForm>,
) -> Response {
    let htmx = is_htmx(&headers);
    match save_attempt(&state, &form).await {
        Ok(id) if htmx => {
            let ctx = queue_ctx(&state, true, |states| saved_toast(states, id)).await;
            match ctx {
                Ok(q) => render(QueueFragment { q }),
                Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
            }
        }
        Ok(id) => Redirect::to(&format!("/?saved={id}")).into_response(),
        Err(Fail::Invalid(msg)) if htmx => htmx_queue(&state, message(msg, true)).await,
        Err(Fail::Invalid(msg)) => {
            render_new_form(&state, form, Some(msg), StatusCode::UNPROCESSABLE_ENTITY).await
        }
        Err(Fail::Internal(m)) => internal(&m),
    }
}

async fn delete_attempt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let deleted = match repo::delete_attempt(&state.pool, id).await {
        Ok(d) => d,
        Err(e) => return internal(&e.to_string()),
    };
    if !is_htmx(&headers) {
        return Redirect::to("/").into_response();
    }
    let toast = if deleted {
        message("Попытка отменена", false)
    } else {
        message("Попытка уже удалена", true)
    };
    htmx_queue(&state, toast).await
}

#[derive(serde::Serialize)]
struct ApiProblem {
    number: i32,
    title: String,
    difficulty: &'static str,
    pattern_id: i32,
    pattern: String,
    last_note: Option<String>,
}

async fn api_problem(State(state): State<AppState>, Path(n): Path<i32>) -> Response {
    let note = match repo::last_note(&state.pool, n).await {
        Ok(n) => n,
        Err(e) => return internal(&e.to_string()),
    };
    match repo::get_problem(&state.pool, n).await {
        Ok(Some(p)) => Json(ApiProblem {
            last_note: note,
            number: p.number,
            title: p.title,
            difficulty: match p.difficulty {
                Difficulty::Easy => "Easy",
                Difficulty::Medium => "Medium",
                Difficulty::Hard => "Hard",
            },
            pattern_id: p.pattern_id,
            pattern: p.pattern,
        })
        .into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "Задача не найдена").into_response(),
        Err(e) => internal(&e.to_string()),
    }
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

const IMPORT_LIMIT: usize = 5 * 1024 * 1024;

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    active: &'static str,
}

#[derive(Template)]
#[template(path = "import_preview.html")]
struct ImportPreviewPage {
    active: &'static str,
    errors: Vec<String>,
    plan: Option<ImportPlan>,
    csv_b64: String,
}

#[derive(Template)]
#[template(path = "import_result.html")]
struct ImportResultPage {
    active: &'static str,
    errors: Vec<String>,
    plan: Option<ImportPlan>,
}

async fn settings() -> Response {
    render(SettingsPage { active: "settings" })
}

fn error_lines(errors: Vec<ImportError>) -> Vec<String> {
    errors.iter().map(ToString::to_string).collect()
}

fn server_error(e: impl std::fmt::Display) -> Response {
    tracing::error!("import: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Ошибка сервера").into_response()
}

async fn import_preview(State(state): State<AppState>, mut form: Multipart) -> Response {
    let mut bytes = None;
    loop {
        match form.next_field().await {
            Ok(Some(field)) if field.name() == Some("file") => match field.bytes().await {
                Ok(b) => bytes = Some(b),
                Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
            },
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        }
    }
    let Some(bytes) = bytes.filter(|b| !b.is_empty()) else {
        return render(ImportPreviewPage {
            active: "settings",
            errors: vec!["файл не выбран".into()],
            plan: None,
            csv_b64: String::new(),
        });
    };
    let rows = match import::parse_csv(&bytes) {
        Ok(rows) => rows,
        Err(errors) => {
            return render(ImportPreviewPage {
                active: "settings",
                errors: error_lines(errors),
                plan: None,
                csv_b64: String::new(),
            });
        }
    };
    match import::plan_import(&state.pool, &rows).await {
        Ok(plan) => render(ImportPreviewPage {
            active: "settings",
            errors: vec![],
            plan: Some(plan),
            // base64: браузер нормализует переводы строк в значениях полей до CRLF.
            csv_b64: B64.encode(&bytes),
        }),
        Err(e) => server_error(e),
    }
}

#[derive(serde::Deserialize)]
struct ImportForm {
    csv: String,
}

async fn import_apply(State(state): State<AppState>, Form(form): Form<ImportForm>) -> Response {
    let rows = match B64.decode(form.csv.trim()) {
        Ok(bytes) => import::parse_csv(&bytes),
        Err(_) => Err(vec![ImportError {
            line: 0,
            message: "повреждённые данные формы, загрузите файл заново".into(),
        }]),
    };
    let rows = match rows {
        Ok(rows) => rows,
        Err(errors) => {
            return render(ImportResultPage {
                active: "settings",
                errors: error_lines(errors),
                plan: None,
            });
        }
    };
    match import::apply_import(&state.pool, &rows).await {
        Ok(plan) => render(ImportResultPage {
            active: "settings",
            errors: vec![],
            plan: Some(plan),
        }),
        Err(e) => server_error(e),
    }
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
        for path in [
            "/",
            "/history",
            "/problems",
            "/settings",
            "/attempts/new",
            "/api/problems/1",
        ] {
            let resp = app()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{path}");
            assert_eq!(resp.headers()[header::LOCATION], "/login");
        }
    }

    #[tokio::test]
    async fn import_requires_login() {
        for path in ["/import/preview", "/import"] {
            let resp = app()
                .oneshot(Request::post(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{path}");
            assert_eq!(resp.headers()[header::LOCATION], "/login");
        }
    }

    #[tokio::test]
    async fn attempt_posts_require_login() {
        for path in ["/attempts", "/attempts/1/delete"] {
            let resp = app()
                .oneshot(Request::post(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{path}");
            assert_eq!(resp.headers()[header::LOCATION], "/login");
        }
    }

    fn form(pairs: &[(&str, &str)]) -> AttemptForm {
        let mut f = AttemptForm::default();
        for (k, v) in pairs {
            let v = v.to_string();
            match *k {
                "problem" => f.problem = v,
                "minutes" => f.minutes = v,
                "help" => f.help = v,
                "note" => f.note = v,
                "solved_on" => f.solved_on = v,
                "title" => f.title = v,
                "difficulty" => f.difficulty = v,
                "pattern_id" => f.pattern_id = v,
                _ => panic!("{k}"),
            }
        }
        f
    }

    const D: Date = time::macros::date!(2026 - 12 - 06);

    #[test]
    fn parse_attempt_ok_with_defaults() {
        let p = parse_attempt(
            &form(&[("problem", "560"), ("minutes", "0"), ("help", "Notes")]),
            D,
        )
        .unwrap();
        assert_eq!(
            p,
            ParsedAttempt {
                number: 560,
                minutes: 0,
                help: Help::Notes,
                note: None,
                solved_on: D,
            }
        );
    }

    #[test]
    fn newlines_are_normalized() {
        assert_eq!(normalize_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
        let f = form(&[
            ("problem", "1"),
            ("minutes", "5"),
            ("help", "None"),
            ("note", "x\r\ny\r\n"),
        ]);
        let p = parse_attempt(&f, D).unwrap();
        assert_eq!(p.note.as_deref(), Some("x\ny"));
    }

    #[test]
    fn parse_attempt_date_and_note() {
        let p = parse_attempt(
            &form(&[
                ("problem", " 1 "),
                ("minutes", "12"),
                ("help", "None"),
                ("note", "  idea  "),
                ("solved_on", "2026-12-01"),
            ]),
            D,
        )
        .unwrap();
        assert_eq!(p.note.as_deref(), Some("idea"));
        assert_eq!(p.solved_on, time::macros::date!(2026 - 12 - 01));
    }

    #[test]
    fn parse_attempt_rejects_bad_input() {
        let ok = [("problem", "1"), ("minutes", "5"), ("help", "None")];
        let with = |k: &str, v: &str| {
            let mut pairs: Vec<_> = ok.iter().copied().filter(|(key, _)| *key != k).collect();
            pairs.push((k, v));
            parse_attempt(&form(&pairs), D)
        };
        assert!(with("minutes", "-1").is_err());
        assert!(with("minutes", "").is_err());
        assert!(with("minutes", "1.5").is_err());
        assert!(with("minutes", "abc").is_err());
        assert!(with("minutes", "99999999999").is_err());
        assert!(with("help", "").is_err());
        assert!(with("help", "Cheat").is_err());
        assert!(with("problem", "0").is_err());
        assert!(with("problem", "x").is_err());
        assert!(with("solved_on", "06.12.2026").is_err());
    }

    #[test]
    fn parse_new_problem_requires_all_fields() {
        let patterns = vec![PatternRow {
            id: 3,
            name: "Heap".into(),
        }];
        let good = [
            ("title", "Two Sum"),
            ("difficulty", "Easy"),
            ("pattern_id", "3"),
        ];
        assert!(parse_new_problem(&form(&good), 1, &patterns).is_ok());
        for skip in ["title", "difficulty", "pattern_id"] {
            let pairs: Vec<_> = good.iter().copied().filter(|(k, _)| *k != skip).collect();
            assert!(
                parse_new_problem(&form(&pairs), 1, &patterns).is_err(),
                "{skip}"
            );
        }
        // Паттерна с таким id нет.
        let bad = [("title", "T"), ("difficulty", "Easy"), ("pattern_id", "99")];
        assert!(parse_new_problem(&form(&bad), 1, &patterns).is_err());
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
                Request::get("/history")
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

    // --- Тесты с БД: docker compose up -d && cargo test -- --include-ignored ---

    const NOON: &str = "2026-12-06T12:00:00Z";

    async fn seed(pool: &PgPool, tz: &str) {
        sqlx::query("INSERT INTO settings (id, timezone) VALUES (1, $1)")
            .bind(tz)
            .execute(pool)
            .await
            .unwrap();
    }

    /// Задача #1 (Medium) с одной попыткой 2026-11-01: на 2026-12-06 просрочена.
    async fn seed_overdue(pool: &PgPool) {
        sqlx::query(
            "INSERT INTO problems (number, title, difficulty, pattern_id)
             VALUES (1, 'Two Sum', 'Medium', (SELECT id FROM patterns ORDER BY sort_order LIMIT 1))",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO attempts (problem, solved_on, minutes, help) VALUES (1, '2026-11-01', 10, 'None')",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    async fn first_pattern(pool: &PgPool) -> i32 {
        sqlx::query_scalar("SELECT id FROM patterns ORDER BY sort_order LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn count(pool: &PgPool, table: &str) -> i64 {
        let sql = match table {
            "attempts" => "SELECT count(*) FROM attempts",
            "problems" => "SELECT count(*) FROM problems",
            _ => panic!("unknown table {table}"),
        };
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
    }

    struct Client {
        app: Router,
        cookie: String,
    }

    impl Client {
        async fn new(pool: PgPool, now: &'static str) -> Self {
            let state = AppState::new(pool, "0123456789abcdef0123456789abcdef", PASSWORD)
                .with_clock(Arc::new(move || now.parse().unwrap()));
            let app = router(state);
            let resp = app.clone().oneshot(login_req(PASSWORD)).await.unwrap();
            let cookie = resp.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned();
            Self { app, cookie }
        }

        async fn get(&self, path: &str) -> Response {
            self.app
                .clone()
                .oneshot(
                    Request::get(path)
                        .header(header::COOKIE, &self.cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
        }

        async fn post(&self, path: &str, form: &str, htmx: bool) -> Response {
            let mut req = Request::post(path)
                .header(header::COOKIE, &self.cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if htmx {
                req = req.header("hx-request", "true");
            }
            self.app
                .clone()
                .oneshot(req.body(Body::from(form.to_owned())).unwrap())
                .await
                .unwrap()
        }
    }

    fn location(resp: &Response) -> String {
        resp.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_owned()
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn queue_shows_overdue_problem(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool, NOON).await;
        let html = body(c.get("/").await).await;
        assert!(html.contains("Two Sum"), "{html}");
        assert!(html.contains("просрочено 32 дн"), "{html}");
        assert!(!html.contains("Сделано сегодня"));
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn post_attempt_moves_problem_to_done_today(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;

        let resp = c
            .post("/attempts", "problem=1&minutes=12&help=None", true)
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let html = body(resp).await;
        assert!(
            html.contains("Записано: Clean, повтор через 11 дн"),
            "{html}"
        );
        assert!(html.contains("hx-swap-oob"), "toast must be OOB");
        assert!(html.contains("Сделано сегодня (1)"));
        assert!(html.contains("На сегодня повторов нет"));
        assert_eq!(count(&pool, "attempts").await, 2);

        // Страница после перезагрузки: тот же результат.
        let html = body(c.get("/").await).await;
        assert!(html.contains("Сделано сегодня (1)"));
        assert!(!html.contains("Скоро ("));
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn post_attempt_without_htmx_redirects(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        let resp = c
            .post(
                "/attempts",
                "problem=1&minutes=40&help=None&note=hello",
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        let loc = location(&resp);
        assert!(loc.starts_with("/?saved="), "{loc}");
        // 40 мин > лимита Medium (25) → Slow; prev 3 → round(4.5) = 5.
        let html = body(c.get(&loc).await).await;
        assert!(html.contains("Записано: Slow, повтор через 5 дн"), "{html}");
        let note: Option<String> =
            sqlx::query_scalar("SELECT note FROM attempts ORDER BY id DESC LIMIT 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(note.as_deref(), Some("hello"));
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn reset_with_short_interval_is_not_in_soon(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool, NOON).await;
        let html = body(
            c.post("/attempts", "problem=1&minutes=5&help=Solution", true)
                .await,
        )
        .await;
        assert!(
            html.contains("Записано: Reset, повтор через 2 дн"),
            "{html}"
        );
        assert!(html.contains("Сделано сегодня (1)"));
        assert!(!html.contains("Скоро ("), "{html}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn new_problem_via_plus_form(pool: PgPool) {
        seed(&pool, "UTC").await;
        let pattern = first_pattern(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;

        let page = body(c.get("/attempts/new").await).await;
        assert!(page.contains("name=\"pattern_id\""));

        let form = format!(
            "problem=900&title=Brand+New&difficulty=Hard&pattern_id={pattern}&minutes=20&help=None"
        );
        let resp = c.post("/attempts", &form, false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(count(&pool, "problems").await, 1);
        assert_eq!(count(&pool, "attempts").await, 1);

        let html = body(c.get(&location(&resp)).await).await;
        assert!(
            html.contains("Записано: Clean, повтор через 3 дн"),
            "{html}"
        );
        assert!(html.contains("Сделано сегодня (1)"));
        assert!(html.contains("<b>1/2</b>"), "новых сегодня: {html}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn attempt_for_existing_ignores_new_problem_fields(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        // Поля новой задачи не нужны: задача #1 уже есть.
        let resp = c
            .post("/attempts", "problem=1&minutes=5&help=None", false)
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(count(&pool, "problems").await, 1);
        assert_eq!(count(&pool, "attempts").await, 2);
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn undo_returns_problem_to_queue(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        c.post("/attempts", "problem=1&minutes=12&help=None", true)
            .await;
        let id: i64 = sqlx::query_scalar("SELECT max(id) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap();

        let resp = c.post(&format!("/attempts/{id}/delete"), "", true).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let html = body(resp).await;
        assert!(html.contains("Two Sum"), "{html}");
        assert!(html.contains("просрочено 32 дн"));
        assert!(!html.contains("Сделано сегодня"));
        assert_eq!(count(&pool, "attempts").await, 1);
        // Задача с оставшейся попыткой не удаляется.
        assert_eq!(count(&pool, "problems").await, 1);
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn undo_of_new_problem_deletes_it(pool: PgPool) {
        seed(&pool, "UTC").await;
        let pattern = first_pattern(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        let form = format!(
            "problem=900&title=Brand+New&difficulty=Easy&pattern_id={pattern}&minutes=3&help=None"
        );
        c.post("/attempts", &form, false).await;
        assert_eq!(count(&pool, "problems").await, 1);
        let id: i64 = sqlx::query_scalar("SELECT id FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap();

        let resp = c.post(&format!("/attempts/{id}/delete"), "", false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(count(&pool, "attempts").await, 0);
        assert_eq!(count(&pool, "problems").await, 0);

        // Повторная отмена не падает.
        let resp = c.post(&format!("/attempts/{id}/delete"), "", true).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn invalid_input_is_message_not_500(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let pattern = first_pattern(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;

        let bad = [
            "problem=1&minutes=-1&help=None",
            "problem=1&minutes=x&help=None",
            "problem=1&minutes=5&help=Cheat",
            "problem=1&minutes=5",
            "problem=&minutes=5&help=None",
            // Новая задача без названия / с неизвестным паттерном.
            "problem=2&minutes=5&help=None&difficulty=Easy&pattern_id=1",
            "problem=2&minutes=5&help=None&title=T&difficulty=Easy&pattern_id=999999",
        ];
        for form in bad {
            let resp = c.post("/attempts", form, false).await;
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{form}");
            assert!(body(resp).await.contains("class=\"error\""), "{form}");

            let resp = c.post("/attempts", form, true).await;
            assert_eq!(resp.status(), StatusCode::OK, "{form}");
            assert!(body(resp).await.contains("toast-error"), "{form}");
        }
        assert_eq!(count(&pool, "attempts").await, 1);
        assert_eq!(count(&pool, "problems").await, 1);
        let _ = pattern;
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn today_follows_settings_timezone(pool: PgPool) {
        // 23:30 UTC 6 декабря — в Окленде уже 7-е.
        seed(&pool, "Pacific/Auckland").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), "2026-12-06T23:30:00Z").await;
        c.post("/attempts", "problem=1&minutes=5&help=None", false)
            .await;
        let solved: Date = sqlx::query_scalar("SELECT max(solved_on) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(solved, time::macros::date!(2026 - 12 - 07));
        let html = body(c.get("/").await).await;
        assert!(html.contains("Сделано сегодня (1)"));
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn api_problem_json_and_404(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool, NOON).await;
        let resp = c.get("/api/problems/1").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let json = body(resp).await;
        assert!(json.contains("\"title\":\"Two Sum\""), "{json}");
        assert!(json.contains("\"difficulty\":\"Medium\""), "{json}");
        assert!(json.contains("\"pattern_id\""), "{json}");
        let resp = c.get("/api/problems/999").await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn last_note_is_latest_non_empty(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        let json = body(c.get("/api/problems/1").await).await;
        assert!(json.contains("\"last_note\":null"), "{json}");
        for (day, note) in [
            ("2026-11-02", Some("first")),
            ("2026-11-03", Some("second")),
            ("2026-11-04", Some("  ")),
            ("2026-11-05", None),
        ] {
            sqlx::query(
                "INSERT INTO attempts (problem, solved_on, minutes, help, note) VALUES (1, $1::date, 5, 'Solution', $2)",
            )
            .bind(day)
            .bind(note)
            .execute(&pool)
            .await
            .unwrap();
        }
        let json = body(c.get("/api/problems/1").await).await;
        assert!(json.contains("\"last_note\":\"second\""), "{json}");
        let html = body(c.get("/").await).await;
        assert!(html.contains(">second</textarea>"), "{html}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn queue_is_limited_and_sorted(pool: PgPool) {
        seed(&pool, "UTC").await;
        let pattern = first_pattern(&pool).await;
        // 10 задач, у #n последняя попытка давно: чем больше n, тем меньше просрочка.
        for n in 1..=10 {
            sqlx::query(
                "INSERT INTO problems (number, title, difficulty, pattern_id) VALUES ($1, $2, 'Easy', $3)",
            )
            .bind(n)
            .bind(format!("Task {n}"))
            .bind(pattern)
            .execute(&pool)
            .await
            .unwrap();
            // due = solved_on + 3.
            let solved = time::macros::date!(2026 - 11 - 01) + time::Duration::days(i64::from(n));
            sqlx::query(
                "INSERT INTO attempts (problem, solved_on, minutes, help) VALUES ($1, $2, 5, 'None')",
            )
            .bind(n)
            .bind(solved)
            .execute(&pool)
            .await
            .unwrap();
        }
        let c = Client::new(pool, NOON).await;
        let html = body(c.get("/").await).await;
        assert!(html.contains("Переносится на завтра (2)"), "{html}");
        let first = html.find("Task 1<").unwrap();
        let second = html.find("Task 2<").unwrap();
        assert!(first < second, "самые просроченные сверху");
        // Задачи 9 и 10 — в блоке переноса, после его заголовка.
        let deferred = html.find("Переносится на завтра").unwrap();
        assert!(html.find("Task 9<").unwrap() > deferred);
        assert!(html.find("Task 8<").unwrap() < deferred);
    }
}
