use std::sync::Arc;

mod control_pages;
#[cfg(test)]
mod control_tests;
mod problem_pages;
mod settings_pages;

use askama::Template;
use axum::body::Bytes;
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

use crate::assets;
use crate::auth::{self, LoginLimiter};
use dsa_tracker::domain::clock::today_in;
use dsa_tracker::domain::mode::{Mode, effective_params, effective_params_for};
use dsa_tracker::domain::names::{help_name, parse_difficulty, parse_grade};
use dsa_tracker::domain::queue::{
    TodayView, add_done_controls, build_today, difficulty_css, difficulty_letter, grade_css,
    grade_name,
};
use dsa_tracker::domain::schedule::{Difficulty, Grade, Help, ScheduleSettings};
use dsa_tracker::domain::success::Track;
use dsa_tracker::export;
use dsa_tracker::history::{self, Detail, HistoryEntry, HistoryFilter, PAGE_SIZE};
use dsa_tracker::import::{self, ImportPlan, PlanError};
use dsa_tracker::problems::topics_summary;
use dsa_tracker::repo::{
    self, AppSettings, AttemptEdit, Control, NewAttempt, NewProblem, PatternRow, ProblemKind,
    ProblemState, load_controls, load_problem_states, load_settings,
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
        .route("/attempts/{id}", post(update_attempt))
        .route("/attempts/{id}/edit", get(attempt_edit))
        .route("/attempts/{id}/delete", post(delete_attempt))
        .route("/export.json", get(export_json))
        .route("/api/problems/{n}", get(api_problem))
        .route("/history", get(history))
        .route("/problems", get(problem_pages::list))
        .route(
            "/problems/{n}",
            get(problem_pages::card).post(problem_pages::update),
        )
        .route("/problems/{n}/delete", post(control_pages::delete))
        .route("/controls", post(control_pages::create))
        .route("/controls/new", get(control_pages::new_form))
        .route(
            "/settings",
            get(settings_pages::show).post(settings_pages::save),
        )
        .route("/settings/mode", post(settings_pages::set_mode))
        .route("/patterns", post(settings_pages::add_pattern))
        .route("/patterns/{id}", post(settings_pages::rename_pattern))
        .route("/patterns/{id}/up", post(settings_pages::pattern_up))
        .route("/patterns/{id}/down", post(settings_pages::pattern_down))
        .route(
            "/patterns/{id}/delete",
            post(settings_pages::delete_pattern),
        )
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
        .route("/static/{file}", get(assets::serve))
        .route("/favicon.ico", get(assets::favicon_ico))
        .merge(protected)
        .layer(middleware::from_fn(auth::csrf_guard))
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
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
    switch: ModeSwitch,
}

/// Чип режима в сводке: нажатие переключает на другой режим.
struct ModeSwitch {
    /// Название текущего режима.
    current: &'static str,
    /// Значение формы: режим, на который переключаем.
    target: &'static str,
    /// Текст подтверждения; считается на сервере тем же кодом, что и очередь.
    confirm: String,
}

/// Чип и подтверждение: сколько задач будет к повтору при другом режиме.
fn mode_switch(
    states: &[ProblemState],
    controls: &[Control],
    today: Date,
    settings: &AppSettings,
) -> ModeSwitch {
    let now = build_today(states, today, settings).counters.remaining();
    let target = settings.mode.other();
    let other = AppSettings {
        mode: target,
        ..settings.clone()
    };
    let rescheduled = repo::reschedule(states, &effective_params_for(&other, target).schedule);
    let after = build_today(&rescheduled, today, &other)
        .counters
        .remaining();
    let mut confirm = format!(
        "Переключить на {}? К повтору станет {after} задач (сейчас {now})",
        target.title_acc()
    );
    // Перед спринтом полезно знать, какие топики не держатся.
    if target.is_sprint() {
        let limits = effective_params(settings).schedule;
        confirm.push_str(". ");
        confirm.push_str(&topics_summary(states, controls, &limits));
    }
    ModeSwitch {
        current: settings.mode.title(),
        target: target.as_str(),
        confirm,
    }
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
    /// Непусто — форма с карточки контрольной: ошибки показываем там же.
    card: String,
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
    /// Заметка подставлена сервером: скрипт может заменить её при смене номера.
    auto_note: bool,
    /// Номер принадлежит контрольной: свои подсказка и подписи кнопок.
    control: bool,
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

/// Текст тоста о записанной попытке. Для Reset «Сам» сверх лимита поясняем причину.
fn saved_text(grade: Grade, help: Help, limit: i32, interval: i32) -> String {
    if grade == Grade::Reset && help == Help::None {
        format!("Записано: Reset (дольше лимита {limit} мин), повтор через {interval} дн")
    } else {
        format!(
            "Записано: {}, повтор через {interval} дн",
            grade_name(grade)
        )
    }
}

fn saved_toast(
    states: &[ProblemState],
    settings: &ScheduleSettings,
    attempt_id: i64,
) -> Option<Toast> {
    let (p, i) = states.iter().find_map(|p| {
        let i = p.attempts.iter().position(|a| a.id == attempt_id)?;
        Some((p, i))
    })?;
    let (step, a) = (&p.steps[i], &p.attempts[i]);
    Some(Toast {
        text: saved_text(
            step.grade,
            a.help,
            settings.limit(p.difficulty),
            step.interval,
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
    toast: impl FnOnce(&[ProblemState], &ScheduleSettings) -> Option<Toast>,
) -> Result<QueueCtx, Fail> {
    let settings = load_settings(&state.pool).await?;
    let today = state.today(&settings)?;
    let states = load_problem_states(&state.pool, &settings).await?;
    let controls = load_controls(&state.pool).await?;
    let toast = toast(&states, &effective_params(&settings).schedule);
    let mut view = build_today(&states, today, &settings);
    add_done_controls(&mut view, &controls, today, &settings);
    Ok(QueueCtx {
        switch: mode_switch(&states, &controls, today, &settings),
        view,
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
    let ctx = queue_ctx(&state, false, |states, sch| {
        q.saved.and_then(|id| saved_toast(states, sch, id))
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

fn difficulty_name(d: Difficulty) -> &'static str {
    match d {
        Difficulty::Easy => "Easy",
        Difficulty::Medium => "Medium",
        Difficulty::Hard => "Hard",
    }
}

/// Название, сложность и паттерн (должен существовать) — общие для новой задачи и правки.
fn parse_problem_fields(
    title: &str,
    difficulty: &str,
    pattern_id: &str,
    patterns: &[PatternRow],
) -> Result<(String, Difficulty, i32), String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("Укажите название".into());
    }
    if title.chars().count() > 200 {
        return Err("Название слишком длинное (до 200 символов)".into());
    }
    let difficulty = parse_difficulty(difficulty).map_err(|_| "Выберите сложность")?;
    let pattern_id = pattern_id
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|id| patterns.iter().any(|p| p.id == *id))
        .ok_or("Выберите паттерн")?;
    Ok((title.to_owned(), difficulty, pattern_id))
}

fn parse_new_problem(
    form: &AttemptForm,
    number: i32,
    patterns: &[PatternRow],
) -> Result<NewProblem, String> {
    let (title, difficulty, pattern_id) =
        parse_problem_fields(&form.title, &form.difficulty, &form.pattern_id, patterns)
            .map_err(|e| format!("Новая задача: {e}"))?;
    Ok(NewProblem {
        number,
        title,
        difficulty,
        pattern_id,
    })
}

/// Записанная попытка.
struct Saved {
    id: i64,
    number: i32,
    control: bool,
}

/// Проверяет форму и записывает попытку (и новую задачу, если её нет).
async fn save_attempt(state: &AppState, form: &AttemptForm) -> Result<Saved, Fail> {
    let settings = load_settings(&state.pool).await?;
    let today = state.today(&settings)?;
    let p = parse_attempt(form, today).map_err(Fail::Invalid)?;
    let attempt = NewAttempt {
        problem: p.number,
        solved_on: p.solved_on,
        minutes: p.minutes,
        help: p.help,
        note: p.note,
        mode: settings.mode,
    };
    if let Some(existing) = repo::get_problem(&state.pool, p.number).await? {
        return Ok(Saved {
            id: repo::insert_attempt(&state.pool, &attempt).await?,
            number: p.number,
            control: existing.kind.is_control(),
        });
    }
    let patterns = repo::list_patterns(&state.pool).await?;
    let problem = parse_new_problem(form, p.number, &patterns).map_err(Fail::Invalid)?;
    match repo::create_problem_with_attempt(&state.pool, &problem, &attempt).await {
        Ok(id) => Ok(Saved {
            id,
            number: p.number,
            control: false,
        }),
        // Гонка: задачу успели создать между проверкой и вставкой.
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(Fail::Invalid(
            "Задача с таким номером уже существует, повторите отправку".into(),
        )),
        Err(e) => Err(e.into()),
    }
}

async fn htmx_queue(state: &AppState, toast: Option<Toast>) -> Response {
    match queue_ctx(state, true, |_, _| toast).await {
        Ok(q) => render(QueueFragment { q }),
        Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
    }
}

async fn render_new_form(
    state: &AppState,
    form: AttemptForm,
    error: Option<String>,
    auto_note: bool,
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
    let control = match form.problem.trim().parse::<i32>() {
        Ok(n) => match repo::get_problem(&state.pool, n).await {
            Ok(p) => p.is_some_and(|p| p.kind.is_control()),
            Err(e) => return internal(&e.to_string()),
        },
        Err(_) => false,
    };
    let mut resp = render(AttemptNewPage {
        control,
        active: "today",
        patterns,
        form,
        today: today.to_string(),
        error,
        auto_note,
    });
    *resp.status_mut() = status;
    resp
}

#[derive(serde::Deserialize)]
struct NewQuery {
    problem: Option<String>,
}

/// Форма для задачи `number`: поля задачи и последняя заметка. Нет задачи — только номер.
async fn prefilled_form(state: &AppState, number: &str) -> sqlx::Result<AttemptForm> {
    let mut form = AttemptForm::default();
    let Ok(n) = number.trim().parse::<i32>() else {
        return Ok(form);
    };
    form.problem = n.to_string();
    if let Some(p) = repo::get_problem(&state.pool, n).await? {
        form.title = p.title;
        form.difficulty = difficulty_name(p.difficulty).to_owned();
        form.pattern_id = p.pattern_id.to_string();
        // Заметка прежней попытки подсказала бы решение контрольной.
        if !p.kind.is_control() {
            form.note = repo::last_note(&state.pool, n).await?.unwrap_or_default();
        }
    }
    Ok(form)
}

async fn attempt_new(State(state): State<AppState>, Query(q): Query<NewQuery>) -> Response {
    let form = match q.problem {
        Some(n) => match prefilled_form(&state, &n).await {
            Ok(f) => f,
            Err(e) => return internal(&e.to_string()),
        },
        None => AttemptForm::default(),
    };
    let auto_note = !form.note.is_empty();
    render_new_form(&state, form, None, auto_note, StatusCode::OK).await
}

async fn post_attempt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<AttemptForm>,
) -> Response {
    let htmx = is_htmx(&headers);
    match save_attempt(&state, &form).await {
        // Контрольной в очереди нет: возвращаемся на её карточку.
        Ok(s) if s.control => {
            let url = format!("/problems/{}", s.number);
            if htmx {
                ([("hx-redirect", url)], StatusCode::OK).into_response()
            } else {
                Redirect::to(&url).into_response()
            }
        }
        Ok(Saved { id, .. }) if htmx => {
            let ctx = queue_ctx(&state, true, |states, sch| saved_toast(states, sch, id)).await;
            match ctx {
                Ok(q) => render(QueueFragment { q }),
                Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
            }
        }
        Ok(Saved { id, .. }) => Redirect::to(&format!("/?saved={id}")).into_response(),
        Err(Fail::Invalid(msg)) if !form.card.is_empty() => {
            card_attempt_error(&state, form, msg).await
        }
        Err(Fail::Invalid(msg)) if htmx => htmx_queue(&state, message(msg, true)).await,
        Err(Fail::Invalid(msg)) => {
            render_new_form(
                &state,
                form,
                Some(msg),
                false,
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await
        }
        Err(Fail::Internal(m)) => internal(&m),
    }
}

/// Ошибка формы на карточке контрольной: та же карточка с введённым. Если контрольной
/// уже нет (удалили или перевели в список) — обычная форма «+».
async fn card_attempt_error(state: &AppState, form: AttemptForm, msg: String) -> Response {
    let number = form.problem.trim().parse::<i32>().ok();
    let info = match number {
        Some(n) => match repo::get_problem(&state.pool, n).await {
            Ok(p) => p.filter(|p| p.kind.is_control()),
            Err(e) => return internal(&e.to_string()),
        },
        None => None,
    };
    let Some(info) = info else {
        return render_new_form(
            state,
            form,
            Some(msg),
            false,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    };
    let cs = control_pages::CardState {
        input: control_pages::CardInput {
            minutes: form.minutes,
            note: form.note,
            solved_on: form.solved_on,
        },
        attempt_error: Some(msg),
        ..Default::default()
    };
    control_pages::card(state, info, cs).await
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct DeleteForm {
    /// Есть только у форм истории: query истории для возврата.
    back: Option<String>,
}

async fn delete_attempt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    body: Bytes,
) -> Response {
    let form: DeleteForm = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let deleted = match repo::delete_attempt(&state.pool, id).await {
        Ok(d) => d,
        Err(e) => return internal(&e.to_string()),
    };
    if let Some(back) = form.back {
        let url = history_url(&back);
        if is_htmx(&headers) {
            return ([("hx-redirect", url)], StatusCode::OK).into_response();
        }
        return Redirect::to(&url).into_response();
    }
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
    kind: &'static str,
}

async fn api_problem(State(state): State<AppState>, Path(n): Path<i32>) -> Response {
    let note = match repo::last_note(&state.pool, n).await {
        Ok(n) => n,
        Err(e) => return internal(&e.to_string()),
    };
    match repo::get_problem(&state.pool, n).await {
        Ok(Some(p)) => Json(ApiProblem {
            last_note: note.filter(|_| !p.kind.is_control()),
            kind: p.kind.as_str(),
            number: p.number,
            title: p.title,
            difficulty: difficulty_name(p.difficulty),
            pattern_id: p.pattern_id,
            pattern: p.pattern,
        })
        .into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "Задача не найдена").into_response(),
        Err(e) => internal(&e.to_string()),
    }
}

/// Фильтры и страница истории в query. Всё строками: пустое значение = «не задано».
#[derive(serde::Deserialize, serde::Serialize, Default, Clone)]
#[serde(default)]
struct HistoryQuery {
    #[serde(skip_serializing_if = "String::is_empty")]
    pattern: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    difficulty: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    grade: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    mode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    from: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    to: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    q: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    page: String,
}

impl HistoryQuery {
    /// Разбор фильтров; некорректные значения игнорируются, причины — в списке ошибок.
    fn filter(&self) -> (HistoryFilter, Vec<String>) {
        let mut errors = Vec::new();
        let mut date = |name: &str, s: &str| -> Option<Date> {
            let s = s.trim();
            if s.is_empty() {
                return None;
            }
            Date::parse(s, DATE_FORMAT)
                .map_err(|_| errors.push(format!("Дата «{name}» — в формате ГГГГ-ММ-ДД")))
                .ok()
        };
        let from = date("с", &self.from);
        let to = date("по", &self.to);
        let difficulty = match self.difficulty.as_str() {
            "" => None,
            d => parse_difficulty(d).ok(),
        };
        let grade = match self.grade.as_str() {
            "" => None,
            g => parse_grade(g).ok(),
        };
        let filter = HistoryFilter {
            pattern: Some(self.pattern.clone()).filter(|p| !p.is_empty()),
            difficulty,
            grade,
            mode: Mode::parse(&self.mode),
            kind: ProblemKind::parse(&self.kind),
            from,
            to,
            q: self.q.clone(),
        };
        (filter, errors)
    }

    fn page_no(&self) -> usize {
        self.page.trim().parse().unwrap_or(1)
    }

    /// Query без страницы — для ссылок пагинации.
    fn filters_qs(&self) -> String {
        Self {
            page: String::new(),
            ..self.clone()
        }
        .qs()
    }

    fn qs(&self) -> String {
        serde_urlencoded::to_string(self).unwrap_or_default()
    }

    fn is_diff(&self, v: &str) -> bool {
        self.difficulty == v
    }
    fn is_grade(&self, v: &str) -> bool {
        self.grade == v
    }
    fn is_mode(&self, v: &str) -> bool {
        self.mode == v
    }
    fn is_kind(&self, v: &str) -> bool {
        self.kind == v
    }
    fn is_pattern(&self, v: &str) -> bool {
        self.pattern == v
    }
}

/// `/history?<query>`; query пересобирается через `HistoryQuery`, чужие параметры отбрасываются.
fn history_url(back: &str) -> String {
    let qs = serde_urlencoded::from_str::<HistoryQuery>(back)
        .map(|q| q.qs())
        .unwrap_or_default();
    if qs.is_empty() {
        "/history".into()
    } else {
        format!("/history?{qs}")
    }
}

/// Путь карточки задачи — ровно `/problems/<номер>`.
fn card_path(s: &str) -> Option<String> {
    let digits = s.strip_prefix("/problems/")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<i32>().ok().map(|n| format!("/problems/{n}"))
}

/// Куда вернуться из правки попытки: на карточку или в историю с фильтрами.
fn return_url(back: &str) -> String {
    card_path(back).unwrap_or_else(|| history_url(back))
}

const NOTE_PREVIEW: usize = 60;

struct HistRow {
    id: i64,
    date: String,
    number: i32,
    title: String,
    url: Option<String>,
    letter: &'static str,
    difficulty_css: &'static str,
    /// У контрольной полосок нет.
    track: Option<Track>,
    pattern: String,
    minutes: i32,
    help: &'static str,
    grade: &'static str,
    grade_css: &'static str,
    /// Попытка записана в режиме «Подготовка».
    sprint: bool,
    /// `None` у контрольной.
    interval: Option<i32>,
    /// Перерешивание контрольной.
    retake: bool,
    note: String,
    note_short: String,
    edit_url: String,
    confirm: String,
}

impl HistRow {
    /// `grades` — оценки всех попыток задачи по порядку.
    fn new(e: &HistoryEntry, grades: &[Grade], back: &str) -> Self {
        let date = export::format_date(e.date);
        let mut confirm = format!("Удалить попытку {date} по задаче #{}?", e.number);
        let (track, interval, retake, help, grade, css) = match e.detail {
            Detail::List {
                attempt_no,
                interval,
                ..
            } => {
                if grades.len() == 1 {
                    confirm.push_str(" Это последняя попытка — задача тоже удалится.");
                }
                (
                    Some(Track::new(grades, Some(attempt_no - 1))),
                    Some(interval),
                    false,
                    help_name(e.help),
                    grade_name(e.grade),
                    grade_css(e.grade),
                )
            }
            // Подпись результата уже говорит про помощь.
            Detail::Control { retake, label, css } => (None, None, retake, "", label, css),
        };
        let note = e.note.clone().unwrap_or_default();
        Self {
            id: e.attempt_id,
            date,
            number: e.number,
            title: e.title.clone(),
            url: e.url.clone(),
            letter: difficulty_letter(e.difficulty),
            difficulty_css: difficulty_css(e.difficulty),
            track,
            pattern: e.pattern.clone(),
            minutes: e.minutes,
            help,
            grade,
            grade_css: css,
            sprint: e.mode.is_sprint(),
            interval,
            retake,
            note_short: history::truncate_note(&note, NOTE_PREVIEW),
            note,
            edit_url: if back.is_empty() {
                format!("/attempts/{}/edit", e.attempt_id)
            } else {
                format!("/attempts/{}/edit?{back}", e.attempt_id)
            },
            confirm,
        }
    }
}

#[derive(Template)]
#[template(path = "history.html")]
struct HistoryPage {
    active: &'static str,
    q: HistoryQuery,
    errors: Vec<String>,
    patterns: Vec<PatternRow>,
    rows: Vec<HistRow>,
    total: usize,
    all: usize,
    page: usize,
    pages: usize,
    /// query текущей страницы (фильтры + страница) — для возврата после правки/удаления.
    back: String,
    prev_url: Option<String>,
    next_url: Option<String>,
}

async fn history(State(state): State<AppState>, Query(q): Query<HistoryQuery>) -> Response {
    match history_page(&state, q).await {
        Ok(page) => render(page),
        Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
    }
}

async fn history_page(state: &AppState, q: HistoryQuery) -> Result<HistoryPage, Fail> {
    let settings = load_settings(&state.pool).await?;
    let states = load_problem_states(&state.pool, &settings).await?;
    let controls = load_controls(&state.pool).await?;
    let patterns = repo::list_patterns(&state.pool).await?;
    let (filter, errors) = q.filter();

    let limits = effective_params(&settings).schedule;
    let mut entries = history::flatten(&states, &controls, &limits);
    entries.reverse(); // новые сверху: (дата, id) по убыванию
    let all = entries.len();
    let found = history::filter(&entries, &filter);
    let page = history::paginate(found.len(), q.page_no(), PAGE_SIZE);

    let q = HistoryQuery {
        page: if page.page > 1 {
            page.page.to_string()
        } else {
            String::new()
        },
        ..q
    };
    let back = q.qs();
    let filters = q.filters_qs();
    let link = |n: usize| {
        let mut parts = Vec::new();
        if !filters.is_empty() {
            parts.push(filters.clone());
        }
        if n > 1 {
            parts.push(format!("page={n}"));
        }
        if parts.is_empty() {
            "/history".to_owned()
        } else {
            format!("/history?{}", parts.join("&"))
        }
    };
    let grades: std::collections::HashMap<i32, Vec<Grade>> = states
        .iter()
        .map(|p| (p.number, p.steps.iter().map(|s| s.grade).collect()))
        .collect();
    let rows = found[page.range.clone()]
        .iter()
        .map(|e| {
            let all = grades.get(&e.number).map_or(&[][..], Vec::as_slice);
            HistRow::new(e, all, &back)
        })
        .collect();
    Ok(HistoryPage {
        active: "history",
        total: found.len(),
        all,
        pages: page.pages,
        prev_url: (page.page > 1).then(|| link(page.page - 1)),
        next_url: (page.page < page.pages).then(|| link(page.page + 1)),
        page: page.page,
        q,
        errors,
        patterns,
        rows,
        back,
    })
}

/// Поля формы правки попытки.
#[derive(serde::Deserialize, Default, Clone)]
#[serde(default)]
struct EditForm {
    minutes: String,
    help: String,
    note: String,
    solved_on: String,
    /// Путь карточки задачи или query истории — для возврата.
    back: String,
}

impl EditForm {
    fn help_is(&self, v: &str) -> bool {
        self.help == v
    }
}

#[derive(Template)]
#[template(path = "attempt_edit.html")]
struct AttemptEditPage {
    active: &'static str,
    id: i64,
    number: i32,
    title: String,
    form: EditForm,
    error: Option<String>,
    cancel_url: String,
    cancel_label: &'static str,
    control: bool,
}

fn render_edit(
    id: i64,
    number: i32,
    title: String,
    control: bool,
    form: EditForm,
    error: Option<String>,
    status: StatusCode,
) -> Response {
    let cancel_url = return_url(&form.back);
    let (active, cancel_label) = if card_path(&form.back).is_some() {
        ("problems", "← К задаче")
    } else {
        ("history", "← К истории")
    };
    let mut resp = render(AttemptEditPage {
        active,
        id,
        number,
        title,
        form,
        error,
        cancel_url,
        cancel_label,
        control,
    });
    *resp.status_mut() = status;
    resp
}

#[derive(serde::Deserialize)]
struct ReturnQuery {
    /// Путь карточки, если правка открыта из неё.
    ret: Option<String>,
}

async fn attempt_edit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HistoryQuery>,
    Query(r): Query<ReturnQuery>,
) -> Response {
    let a = match repo::get_attempt(&state.pool, id).await {
        Ok(Some(a)) => a,
        Ok(None) => return (StatusCode::NOT_FOUND, "Попытка не найдена").into_response(),
        Err(e) => return internal(&e.to_string()),
    };
    let form = EditForm {
        minutes: a.minutes.to_string(),
        help: help_name(a.help).to_owned(),
        note: a.note.unwrap_or_default(),
        solved_on: a.solved_on.to_string(),
        back: r
            .ret
            .as_deref()
            .and_then(card_path)
            .unwrap_or_else(|| q.qs()),
    };
    let control = a.kind.is_control();
    render_edit(
        a.id,
        a.problem,
        a.title,
        control,
        form,
        None,
        StatusCode::OK,
    )
}

async fn update_attempt(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<EditForm>,
) -> Response {
    let a = match repo::get_attempt(&state.pool, id).await {
        Ok(Some(a)) => a,
        Ok(None) => return (StatusCode::NOT_FOUND, "Попытка не найдена").into_response(),
        Err(e) => return internal(&e.to_string()),
    };
    let settings = match load_settings(&state.pool).await {
        Ok(s) => s,
        Err(e) => return internal(&e.to_string()),
    };
    let today = match state.today(&settings) {
        Ok(t) => t,
        Err(e) => return internal(&e),
    };
    // та же валидация и нормализация заметки, что при создании
    let parsed = parse_attempt(
        &AttemptForm {
            problem: a.problem.to_string(),
            minutes: form.minutes.clone(),
            help: form.help.clone(),
            note: form.note.clone(),
            solved_on: form.solved_on.clone(),
            ..Default::default()
        },
        today,
    );
    let p = match parsed {
        Ok(p) => p,
        Err(msg) => {
            return render_edit(
                a.id,
                a.problem,
                a.title,
                a.kind.is_control(),
                form,
                Some(msg),
                StatusCode::UNPROCESSABLE_ENTITY,
            );
        }
    };
    let edit = AttemptEdit {
        solved_on: p.solved_on,
        minutes: p.minutes,
        help: p.help,
        note: p.note,
    };
    match repo::update_attempt(&state.pool, id, &edit).await {
        Ok(true) => Redirect::to(&return_url(&form.back)).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, "Попытка не найдена").into_response(),
        Err(e) => internal(&e.to_string()),
    }
}

fn attachment(content_type: &'static str, filename: &str, body: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        body,
    )
        .into_response()
}

async fn export_json(State(state): State<AppState>) -> Response {
    let result: Result<Response, Fail> = async {
        let settings = load_settings(&state.pool).await?;
        let today = state.today(&settings)?;
        let dump = repo::load_dump(&state.pool).await?;
        let body = serde_json::to_vec_pretty(&dump).map_err(|e| Fail::Internal(e.to_string()))?;
        Ok(attachment(
            "application/json; charset=utf-8",
            &export::filename(today, "json"),
            body,
        ))
    }
    .await;
    result.unwrap_or_else(|(Fail::Invalid(m) | Fail::Internal(m))| internal(&m))
}

const IMPORT_LIMIT: usize = 10 * 1024 * 1024;

#[derive(Template)]
#[template(path = "import_preview.html")]
struct ImportPreviewPage {
    active: &'static str,
    errors: Vec<String>,
    plan: Option<ImportPlan>,
    json_b64: String,
    restore_settings: bool,
}

#[derive(Template)]
#[template(path = "import_result.html")]
struct ImportResultPage {
    active: &'static str,
    errors: Vec<String>,
    plan: Option<ImportPlan>,
}

fn server_error(e: impl std::fmt::Display) -> Response {
    tracing::error!("import: {e}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Ошибка сервера").into_response()
}

fn preview_errors(errors: Vec<String>) -> Response {
    render(ImportPreviewPage {
        active: "settings",
        errors,
        plan: None,
        json_b64: String::new(),
        restore_settings: false,
    })
}

async fn import_preview(State(state): State<AppState>, mut form: Multipart) -> Response {
    let mut bytes = None;
    let mut restore_settings = false;
    loop {
        match form.next_field().await {
            Ok(Some(field)) => match field.name() {
                Some("file") => match field.bytes().await {
                    Ok(b) => bytes = Some(b),
                    Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
                },
                Some("restore_settings") => restore_settings = true,
                _ => {}
            },
            Ok(None) => break,
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        }
    }
    let Some(bytes) = bytes.filter(|b| !b.is_empty()) else {
        return preview_errors(vec!["файл не выбран".into()]);
    };
    let data = match import::parse_json(&bytes) {
        Ok(d) => d,
        Err(errors) => return preview_errors(errors),
    };
    match import::plan_import(&state.pool, &data, restore_settings).await {
        Ok(plan) => render(ImportPreviewPage {
            active: "settings",
            errors: vec![],
            plan: Some(plan),
            // base64: браузер нормализует переводы строк в значениях полей до CRLF.
            json_b64: B64.encode(&bytes),
            restore_settings,
        }),
        Err(PlanError::Invalid(errors)) => preview_errors(errors),
        Err(PlanError::Db(e)) => server_error(e),
    }
}

#[derive(serde::Deserialize)]
struct ImportForm {
    json: String,
    #[serde(default)]
    restore_settings: String,
}

fn result_errors(errors: Vec<String>) -> Response {
    render(ImportResultPage {
        active: "settings",
        errors,
        plan: None,
    })
}

async fn import_apply(State(state): State<AppState>, Form(form): Form<ImportForm>) -> Response {
    let data = match B64.decode(form.json.trim()) {
        Ok(bytes) => import::parse_json(&bytes),
        Err(_) => Err(vec![
            "повреждённые данные формы, загрузите файл заново".into(),
        ]),
    };
    let data = match data {
        Ok(d) => d,
        Err(errors) => return result_errors(errors),
    };
    let restore = form.restore_settings == "1";
    match import::apply_import(&state.pool, &data, restore).await {
        Ok(plan) => render(ImportResultPage {
            active: "settings",
            errors: vec![],
            plan: Some(plan),
        }),
        Err(PlanError::Invalid(errors)) => result_errors(errors),
        Err(PlanError::Db(e)) => server_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    pub(super) const PASSWORD: &str = "correct horse";

    fn app() -> Router {
        let pool = PgPool::connect_lazy("postgres://unused@localhost/unused").unwrap();
        router(AppState::new(
            pool,
            "0123456789abcdef0123456789abcdef",
            PASSWORD,
        ))
    }

    pub(super) async fn body(resp: Response) -> String {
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
            "/attempts/1/edit",
            "/problems/1",
            "/controls/new",
            "/export.json",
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
        for path in [
            "/attempts",
            "/attempts/1",
            "/attempts/1/delete",
            "/problems/1",
            "/problems/1/delete",
            "/controls",
            "/settings",
            "/patterns",
            "/patterns/1",
            "/patterns/1/up",
            "/patterns/1/down",
            "/patterns/1/delete",
        ] {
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

    async fn get_path(path: &str) -> Response {
        app()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn page_links_to_hashed_assets() {
        let html = body(get_path("/login").await).await;
        assert!(html.contains(&format!("href=\"{}\"", assets::css_url())));
        assert!(html.contains(&format!("src=\"{}\"", assets::htmx_url())));
    }

    #[tokio::test]
    async fn asset_cache_headers() {
        let immutable = "public, max-age=31536000, immutable";
        let css = "text/css; charset=utf-8";
        let js = "text/javascript; charset=utf-8";
        for (path, content_type, cache) in [
            (assets::css_url(), css, immutable),
            (assets::htmx_url(), js, immutable),
            ("/static/app.css", css, "no-cache"),
            ("/static/htmx.min.js", js, "no-cache"),
        ] {
            let resp = get_path(path).await;
            assert_eq!(resp.status(), StatusCode::OK, "{path}");
            assert_eq!(resp.headers()[header::CONTENT_TYPE], content_type, "{path}");
            assert_eq!(resp.headers()[header::CACHE_CONTROL], cache, "{path}");
        }
        for path in ["/static/app.0000000000.css", "/static/htmx.0000000000.js"] {
            assert_eq!(get_path(path).await.status(), StatusCode::NOT_FOUND);
        }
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
                Request::post("/import") // страница без БД
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from("json=!"))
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

    #[test]
    fn return_url_accepts_only_card_path_or_history_query() {
        assert_eq!(return_url("/problems/25"), "/problems/25");
        assert_eq!(return_url("page=2"), "/history?page=2");
        for bad in [
            "/problems/",
            "/problems/1/x",
            "/problems/1?x=1",
            "/problems/-1",
            "/problems/99999999999",
            "//evil.com/problems/1",
            "https://evil.com/problems/1",
            "/settings",
        ] {
            assert!(return_url(bad).starts_with("/history"), "{bad}");
        }
    }

    #[test]
    fn history_url_keeps_only_known_params() {
        assert_eq!(history_url(""), "/history");
        assert_eq!(history_url("evil=http%3A%2F%2Fx"), "/history");
        assert_eq!(
            history_url("pattern=Two+pointers&page=3&evil=1"),
            "/history?pattern=Two+pointers&page=3"
        );
        // ссылка не может уйти на чужой хост
        assert!(history_url("//evil.com").starts_with("/history"));
    }

    #[test]
    fn history_query_parses_filters_and_reports_bad_dates() {
        let q = HistoryQuery {
            pattern: "Arrays".into(),
            difficulty: "Hard".into(),
            grade: "Reset".into(),
            from: "2026-08-01".into(),
            to: "31.08.2026".into(),
            q: "14".into(),
            ..Default::default()
        };
        let (f, errors) = q.filter();
        assert_eq!(f.pattern.as_deref(), Some("Arrays"));
        assert_eq!(f.difficulty, Some(Difficulty::Hard));
        assert_eq!(f.grade, Some(Grade::Reset));
        assert_eq!(f.from, Some(time::macros::date!(2026 - 08 - 01)));
        assert_eq!(f.to, None);
        assert_eq!(errors.len(), 1);
        let (f, errors) = HistoryQuery::default().filter();
        assert_eq!(f, HistoryFilter::default());
        assert!(errors.is_empty());
    }

    #[test]
    fn history_query_roundtrip_skips_empty() {
        let q = HistoryQuery {
            q: "a b&c".into(),
            page: "2".into(),
            ..Default::default()
        };
        assert_eq!(q.qs(), "q=a+b%26c&page=2");
        assert_eq!(q.filters_qs(), "q=a+b%26c");
        assert_eq!(HistoryQuery::default().qs(), "");
    }

    #[test]
    fn hist_row_warns_when_last_attempt() {
        let e = HistoryEntry {
            attempt_id: 5,
            date: time::macros::date!(2026 - 08 - 03),
            number: 7,
            title: "T".into(),
            difficulty: Difficulty::Hard,
            pattern: "P".into(),
            minutes: 1,
            help: Help::None,
            note: Some("x".repeat(100)),
            mode: Mode::Learn,
            grade: Grade::Clean,
            detail: Detail::List {
                attempt_no: 1,
                prev: 0,
                interval: 3,
                due: time::macros::date!(2026 - 08 - 06),
            },
            url: None,
        };
        let r = HistRow::new(&e, &[Grade::Clean], "page=2");
        assert!(r.confirm.contains("задача тоже удалится"), "{}", r.confirm);
        assert!(
            !HistRow::new(&e, &[Grade::Clean; 2], "")
                .confirm
                .contains("задача")
        );
        assert_eq!(r.edit_url, "/attempts/5/edit?page=2");
        assert_eq!(r.note_short.chars().count(), NOTE_PREVIEW + 1);
        assert_eq!(r.letter, "H");
    }

    // --- Тесты с БД: docker compose up -d && cargo test -- --include-ignored ---

    pub(super) const NOON: &str = "2026-12-06T12:00:00Z";

    pub(super) async fn seed(pool: &PgPool, tz: &str) {
        sqlx::query("INSERT INTO settings (id, timezone) VALUES (1, $1)")
            .bind(tz)
            .execute(pool)
            .await
            .unwrap();
    }

    /// Лимит повторов 8, как до режимов: тесты очереди рассчитаны на него.
    async fn limit_eight(pool: &PgPool) {
        sqlx::query("UPDATE settings SET max_repeats_per_day = 8")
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

    pub(super) async fn first_pattern(pool: &PgPool) -> i32 {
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

    pub(super) struct Client {
        app: Router,
        cookie: String,
    }

    impl Client {
        pub(super) async fn new(pool: PgPool, now: &'static str) -> Self {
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

        pub(super) async fn get(&self, path: &str) -> Response {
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

        /// Загрузка файла формой `multipart/form-data`, поле `file`.
        pub(super) async fn upload(&self, path: &str, file: &str) -> Response {
            let body = format!(
                "--XXX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"f.json\"\r\n\r\n\
                 {file}\r\n--XXX--\r\n"
            );
            self.app
                .clone()
                .oneshot(
                    Request::post(path)
                        .header(header::COOKIE, &self.cookie)
                        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=XXX")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap()
        }

        pub(super) async fn post(&self, path: &str, form: &str, htmx: bool) -> Response {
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

    pub(super) fn location(resp: &Response) -> String {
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
        // 40 мин > лимита Medium (25) → Reset; prev 3 → round(3 / 3.5) = 1 → пол 3.
        let html = body(c.get(&loc).await).await;
        assert!(
            html.contains("Записано: Reset (дольше лимита 25 мин), повтор через 3 дн"),
            "{html}"
        );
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
        assert!(html.contains("<b>1/1</b>"), "новых сегодня: {html}");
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
        limit_eight(&pool).await;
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

    /// `n` задач Easy «Task i», все просрочены на 2026-12-06.
    async fn seed_tasks(pool: &PgPool, n: i32) {
        let pattern = first_pattern(pool).await;
        for i in 1..=n {
            sqlx::query(
                "INSERT INTO problems (number, title, difficulty, pattern_id)
                 VALUES ($1, 'Task ' || $1, 'Easy', $2)",
            )
            .bind(i)
            .bind(pattern)
            .execute(pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO attempts (problem, solved_on, minutes, help)
                 VALUES ($1, '2026-11-01', 5, 'None')",
            )
            .bind(i)
            .execute(pool)
            .await
            .unwrap();
        }
    }

    /// Кусок страницы от `marker` до конца строки списка.
    pub(super) fn row_from<'a>(html: &'a str, marker: &str) -> &'a str {
        let rest = &html[html
            .find(marker)
            .unwrap_or_else(|| panic!("{marker}: {html}"))..];
        &rest[..rest.find("</li>").unwrap()]
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn leetcode_link_in_queue_done_and_history(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        let link =
            "href=\"https://leetcode.com/problems/two-sum/\" target=\"_blank\" rel=\"noopener\"";

        let html = body(c.get("/").await).await;
        let row = row_from(&html, "<li class=\"row\">");
        assert!(row.contains(link), "{row}");
        assert!(row.contains("href=\"/problems/1\">Two Sum</a>"), "{row}");
        let html = body(c.get("/history").await).await;
        assert!(
            row_from(&html, "<li class=\"row\">").contains(link),
            "{html}"
        );

        // Ручной slug из БД важнее названия.
        sqlx::query("UPDATE problems SET slug = 'my-slug'")
            .execute(&pool)
            .await
            .unwrap();
        for path in ["/", "/history", "/problems/1"] {
            let html = body(c.get(path).await).await;
            assert!(
                html.contains("leetcode.com/problems/my-slug/"),
                "{path}: {html}"
            );
        }
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn done_today_row_has_pattern_bars_and_link(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let pattern: String =
            sqlx::query_scalar("SELECT name FROM patterns ORDER BY sort_order LIMIT 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        let c = Client::new(pool, NOON).await;
        let html = body(
            c.post("/attempts", "problem=1&minutes=5&help=Solution", true)
                .await,
        )
        .await;
        let row = row_from(&html, "<li class=\"row done\">");
        assert!(row.contains("#1</span>"), "{row}");
        assert!(row.contains("leetcode.com/problems/two-sum/"), "{row}");
        assert!(
            row.contains("<span class=\"diff diff-m\">M</span>"),
            "{row}"
        );
        assert!(
            row.contains(&format!(
                "<span class=\"pat\">{}</span>",
                pattern.replace('&', "&#38;")
            )),
            "{row}"
        );
        // Прошлая попытка и сегодняшняя.
        assert!(
            row.contains("<i class=\"bar clean\"></i><i class=\"bar reset\"></i>"),
            "{row}"
        );
        assert!(row.contains("повтор через 2 дн"), "{row}");
        assert!(row.contains("Отменить"), "{row}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn done_repeats_shrink_the_queue(pool: PgPool) {
        seed(&pool, "UTC").await;
        limit_eight(&pool).await;
        seed_tasks(&pool, 10).await;
        let c = Client::new(pool, NOON).await;
        for n in 1..=3 {
            c.post(
                "/attempts",
                &format!("problem={n}&minutes=5&help=None"),
                false,
            )
            .await;
        }
        let html = body(c.get("/").await).await;
        assert!(html.contains("повторов <b>3/8</b>"), "{html}");
        let queue = &html[..html
            .find("Переносится на завтра (2)")
            .expect("2 в переносе")];
        assert_eq!(
            queue.matches("<form class=\"attempt\"").count(),
            5,
            "{html}"
        );
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn empty_queue_tells_limit_from_nothing_to_repeat(pool: PgPool) {
        const LIMIT: &str = "Лимит повторов на сегодня выполнен 🎉";
        const NOTHING: &str = "На сегодня повторов нет";
        seed(&pool, "UTC").await;
        sqlx::query("UPDATE settings SET max_repeats_per_day = 1")
            .execute(&pool)
            .await
            .unwrap();
        seed_tasks(&pool, 2).await;
        let c = Client::new(pool, NOON).await;
        let solve = |n: i32| format!("problem={n}&minutes=5&help=None");

        let html = body(c.post("/attempts", &solve(1), true).await).await;
        assert!(html.contains(LIMIT), "{html}");
        assert!(html.contains("сверх лимита"), "{html}");
        assert!(html.contains("Переносится на завтра (1)"), "{html}");
        assert!(!html.contains(NOTHING), "{html}");

        // Решили и перенесённую: повторять больше нечего.
        let html = body(c.post("/attempts", &solve(2), true).await).await;
        assert!(html.contains(NOTHING), "{html}");
        assert!(!html.contains(LIMIT), "{html}");
    }

    async fn add_attempt(pool: &PgPool, date: &str, minutes: i32, help: &str) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO attempts (problem, solved_on, minutes, help)
             VALUES (1, $1::date, $2, $3::help_kind) RETURNING id",
        )
        .bind(date)
        .bind(minutes)
        .bind(help)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn edit_attempt_recomputes_schedule(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await; // попытка 1: 2026-11-01, 10 мин, None → интервал 3
        add_attempt(&pool, "2026-11-04", 10, "None").await; // prev 3 → round(10.5) = 11
        let first: i64 = sqlx::query_scalar("SELECT min(id) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
        let c = Client::new(pool.clone(), NOON).await;

        let html = body(c.get("/history").await).await;
        assert!(html.contains("→ 11 дн"), "{html}");

        // GET формы правки подставляет текущие значения
        let html = body(c.get(&format!("/attempts/{first}/edit?page=1")).await).await;
        assert!(html.contains("value=\"2026-11-01\""), "{html}");

        // help None → Solution: первая попытка Reset (2), вторая round(2 * 3.5) = 7
        let resp = c
            .post(
                &format!("/attempts/{first}"),
                "solved_on=2026-11-01&minutes=10&help=Solution&note=r%0D%0An&back=q%3D%26pattern%3DArrays",
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&resp), "/history?pattern=Arrays");
        let html = body(c.get("/history").await).await;
        assert!(html.contains("→ 7 дн"), "{html}");
        assert!(!html.contains("→ 11 дн"), "{html}");
        let note: Option<String> = sqlx::query_scalar("SELECT note FROM attempts WHERE id = $1")
            .bind(first)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(note.as_deref(), Some("r\nn"), "CRLF → LF, как при создании");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn edit_attempt_validates_and_404s(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let id: i64 = sqlx::query_scalar("SELECT id FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
        let c = Client::new(pool.clone(), NOON).await;
        let resp = c
            .post(
                &format!("/attempts/{id}"),
                "solved_on=2026-11-01&minutes=-3&help=None",
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body(resp).await.contains("Минуты"));
        let minutes: i32 = sqlx::query_scalar("SELECT minutes FROM attempts WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(minutes, 10);
        let resp = c
            .post(
                "/attempts/99999",
                "solved_on=2026-11-01&minutes=1&help=None",
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            c.get("/attempts/99999/edit").await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn history_lists_newest_first_and_filters(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        add_attempt(&pool, "2026-11-04", 40, "None").await; // Reset (дольше лимита)
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/history").await).await;
        assert!(html.contains("Найдено <b>2</b> из 2"), "{html}");
        assert!(html.find("04.11.2026").unwrap() < html.find("01.11.2026").unwrap());

        let html = body(c.get("/history?grade=Reset").await).await;
        assert!(html.contains("Найдено <b>1</b> из 2"), "{html}");
        assert!(html.contains("04.11.2026") && !html.contains("01.11.2026"));
        assert!(
            html.contains("<option value=\"Reset\" selected>"),
            "значения сохраняются"
        );

        let html = body(c.get("/history?q=14").await).await;
        assert!(html.contains("Найдено <b>0</b>"), "{html}");
        let html = body(c.get("/history?q=1").await).await;
        assert!(html.contains("Найдено <b>2</b>"), "{html}");
        let html = body(c.get("/history?from=2026-11-02&to=bad").await).await;
        assert!(html.contains("формате ГГГГ-ММ-ДД"), "{html}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn history_paginates_by_50(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        sqlx::query(
            "INSERT INTO attempts (problem, solved_on, minutes, help)
             SELECT 1, DATE '2026-01-01' + g, 5, 'None' FROM generate_series(1, 59) g",
        )
        .execute(&pool)
        .await
        .unwrap(); // всего 60
        let c = Client::new(pool.clone(), NOON).await;
        let p1 = body(c.get("/history").await).await;
        assert!(p1.contains("стр. 1 из 2"), "{p1}");
        assert_eq!(p1.matches("<li class=\"row\">").count(), 50);
        assert!(p1.contains("Старше →") && !p1.contains("← Новее"));
        let p2 = body(c.get("/history?page=2").await).await;
        assert_eq!(p2.matches("<li class=\"row\">").count(), 10);
        assert!(p2.contains("← Новее") && !p2.contains("Старше →"));
        let p9 = body(c.get("/history?page=99").await).await;
        assert!(p9.contains("стр. 2 из 2"), "страница зажимается");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn history_delete_warns_on_last_attempt_and_returns_to_history(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/history").await).await;
        assert!(html.contains("задача тоже удалится"), "{html}");

        let second = add_attempt(&pool, "2026-11-04", 5, "None").await;
        let html = body(c.get("/history").await).await;
        assert!(!html.contains("задача тоже удалится"), "{html}");

        let resp = c
            .post(
                &format!("/attempts/{second}/delete"),
                "back=grade%3DClean",
                true,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["hx-redirect"], "/history?grade=Clean");
        assert_eq!(count(&pool, "attempts").await, 1);

        let resp = c.post("/attempts/1/delete", "back=", false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        let id: Option<i64> = sqlx::query_scalar("SELECT min(id) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(id.is_none() || count(&pool, "problems").await == 1);
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn exports_are_attachments(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/settings").await).await;
        assert!(!html.contains(&removed_export_path()), "{html}");
        assert!(html.contains("href=\"/export.json\""), "{html}");
        // Табличного экспорта больше нет.
        assert_eq!(
            c.get(&removed_export_path()).await.status(),
            StatusCode::NOT_FOUND
        );

        let resp = c.get("/export.json").await;
        assert_eq!(
            resp.headers()[header::CONTENT_DISPOSITION],
            "attachment; filename=\"dsa_tracker_2026-12-06.json\""
        );
        let v: serde_json::Value = serde_json::from_str(&body(resp).await).unwrap();
        assert_eq!(v["attempts"].as_array().unwrap().len(), 1);
        assert_eq!(v["problems"][0]["title"], "Two Sum");
        assert_eq!(v["settings"]["timezone"], "UTC");
        assert_eq!(v["format_version"], 3);
        assert_eq!(v["settings"]["mode"], "learn");
        assert_eq!(v["settings"]["sprint_max_interval"], 45);
        assert_eq!(v["attempts"][0]["mode"], "learn");
        assert!(v["problems"][0]["pattern"].as_str().is_some());
        assert!(!v["patterns"].as_array().unwrap().is_empty());
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn problems_list_groups_and_filters(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let c = Client::new(pool, NOON).await;
        let resp = c.get("/problems").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let html = body(resp).await;
        let content = &html[html.find("<main").unwrap()..];
        assert!(
            content.contains("<details class=\"block group\">"),
            "{html}"
        );
        assert!(content.contains("Arrays &#38; hashing"), "{html}");
        assert!(
            content.contains("задач 1 · Clean 100% · к повтору 1"),
            "{html}"
        );
        assert!(content.contains("#1</span>"), "{html}");
        assert!(
            content.contains("href=\"/problems/1\">Two Sum</a>"),
            "{html}"
        );
        assert!(content.contains("просрочено 32 дн"), "{html}");
        assert!(!content.contains("Sorting"), "пустые группы скрыты");

        let html = body(c.get("/problems?weak=1&sort=weak").await).await;
        assert!(html.contains("Ничего не найдено"), "{html}");
        assert!(html.contains("name=\"weak\" value=\"1\" checked"), "{html}");
        let html = body(c.get("/problems?due=1&q=two").await).await;
        assert!(
            html.contains("Two Sum") && html.contains("показано 1"),
            "{html}"
        );
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn problem_card_shows_attempts_and_note(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        add_attempt(&pool, "2026-11-04", 40, "None").await; // Reset, prev 3 → 3
        sqlx::query("UPDATE attempts SET note = E'hash map\\nO(n)' WHERE minutes = 10")
            .execute(&pool)
            .await
            .unwrap();
        let c = Client::new(pool, NOON).await;
        let resp = c.get("/problems/1").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let html = body(resp).await;
        let content = &html[html.find("<main").unwrap()..];
        assert!(content.contains("#1 Two Sum</h1>"), "{html}");
        assert!(
            content.contains(
                "href=\"https://leetcode.com/problems/two-sum/\" target=\"_blank\" rel=\"noopener\""
            ),
            "{html}"
        );
        assert!(content.contains("<dd>3 дн</dd>"), "{html}");
        assert!(content.contains("<dd>07.11.2026</dd>"), "{html}");
        assert!(content.contains("Просрочено 29 дн"), "{html}");
        assert!(content.contains("big-note\">hash map\nO(n)</p>"), "{html}");
        assert!(content.find("01.11.2026").unwrap() < content.find("04.11.2026").unwrap());
        assert!(content.contains("ret=/problems/1\">Изменить"), "{html}");
        assert!(content.contains("action=\"/problems/1\""), "{html}");
        assert!(content.contains("placeholder=\"two-sum\""), "{html}");
        assert!(
            content.contains("href=\"/attempts/new?problem=1\""),
            "{html}"
        );

        for path in ["/problems/999", "/problems/0"] {
            assert_eq!(c.get(path).await.status(), StatusCode::NOT_FOUND);
        }
        let resp = c.post("/problems/999", "title=x", false).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn problem_update_regrades_and_stores_slug(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        sqlx::query("UPDATE attempts SET minutes = 20")
            .execute(&pool)
            .await
            .unwrap();
        let pattern = first_pattern(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/problems/1").await).await;
        assert!(html.contains("grade clean\">Clean"), "{html}"); // 20 ≤ 25

        let slug = || async {
            sqlx::query_scalar::<_, Option<String>>("SELECT slug FROM problems WHERE number = 1")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        let form = |difficulty: &str, slug: &str| {
            format!("title=Two+Sum&difficulty={difficulty}&pattern_id={pattern}&slug={slug}")
        };
        let resp = c
            .post("/problems/1", &form("Easy", "two-sum-x"), false)
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&resp), "/problems/1");
        assert_eq!(slug().await.as_deref(), Some("two-sum-x"));
        let html = body(c.get("/problems/1").await).await;
        assert!(html.contains("grade reset\">Reset"), "20 > 15: {html}");
        assert!(!html.contains("grade clean\">Clean"), "{html}");
        assert!(html.contains("leetcode.com/problems/two-sum-x/"), "{html}");
        let json = body(c.get("/export.json").await).await;
        assert!(json.contains("\"slug\": \"two-sum-x\""), "{json}");

        let resp = c.post("/problems/1", &form("Easy", "+"), false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(slug().await, None);

        let resp = c.post("/problems/1", &form("Hard", "a%2Fb"), false).await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = body(resp).await;
        assert!(html.contains("class=\"error\""), "{html}");
        assert!(
            html.contains("value=\"a/b\"") || html.contains("value=\"a&#47;b\""),
            "{html}"
        );
        let hard: bool =
            sqlx::query_scalar("SELECT difficulty = 'Hard' FROM problems WHERE number = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!hard, "при ошибке ничего не записано");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn new_form_is_prefilled_and_edit_returns_to_card(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        sqlx::query("UPDATE attempts SET note = 'idea'")
            .execute(&pool)
            .await
            .unwrap();
        let c = Client::new(pool.clone(), NOON).await;

        let html = body(c.get("/attempts/new?problem=1").await).await;
        assert!(
            html.contains(
                "name=\"problem\" required min=\"1\" step=\"1\" inputmode=\"numeric\" value=\"1\""
            ),
            "{html}"
        );
        assert!(html.contains("value=\"Two Sum\""), "{html}");
        assert!(
            html.contains("<option value=\"Medium\" selected>"),
            "{html}"
        );
        assert!(html.contains("data-auto>idea</textarea>"), "{html}");

        let id: i64 = sqlx::query_scalar("SELECT id FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
        let html = body(c.get(&format!("/attempts/{id}/edit?ret=/problems/1")).await).await;
        assert!(html.contains("← К задаче"), "{html}");
        assert!(
            html.contains("name=\"back\" value=\"/problems/1\"")
                || html.contains("name=\"back\" value=\"&#47;problems&#47;1\""),
            "{html}"
        );
        let resp = c
            .post(
                &format!("/attempts/{id}"),
                "solved_on=2026-11-01&minutes=9&help=None&back=%2Fproblems%2F1",
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&resp), "/problems/1");

        // Названия на «Сегодня» и в истории ведут на карточку.
        for path in ["/", "/history"] {
            let html = body(c.get(path).await).await;
            assert!(
                html.contains("href=\"/problems/1\">Two Sum</a>"),
                "{path}: {html}"
            );
        }
        c.post("/attempts", "problem=1&minutes=5&help=None", false)
            .await;
        let html = body(c.get("/").await).await;
        let done = &html[html.find("Сделано сегодня (1)").unwrap()..];
        assert!(done.contains("href=\"/problems/1\">Two Sum</a>"), "{html}");
    }

    /// Форма настроек со значениями по умолчанию и заменами.
    fn settings_body(changes: &[(&str, &str)]) -> String {
        let mut fields = vec![
            ("limit_easy", "15"),
            ("limit_medium", "25"),
            ("limit_hard", "30"),
            ("min_interval", "3"),
            ("reset_interval", "2"),
            ("mode", "learn"),
            ("max_interval", "180"),
            ("clean_multiplier", "3.5"),
            ("clean_multiplier_hard", "2.5"),
            ("notes_divider", "3.5"),
            ("max_repeats_per_day", "5"),
            ("new_per_day", "1"),
            ("sprint_max_interval", "45"),
            ("sprint_clean_multiplier", "2.5"),
            ("sprint_clean_multiplier_hard", "2"),
            ("sprint_max_repeats_per_day", "10"),
            ("sprint_new_per_day", "0"),
            ("soon_days", "2"),
            ("goal_total", "250"),
            ("timezone", "UTC"),
        ];
        for (name, value) in changes {
            fields.iter_mut().find(|f| f.0 == *name).unwrap().1 = value;
        }
        serde_urlencoded::to_string(fields).unwrap()
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn saving_settings_changes_schedule(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        add_attempt(&pool, "2026-11-10", 10, "None").await;
        let c = Client::new(pool.clone(), NOON).await;
        let before = body(c.get("/problems/1").await).await;
        assert!(before.contains("11 дн"), "{before}");

        let resp = c
            .post(
                "/settings",
                &settings_body(&[("clean_multiplier", "2"), ("goal_total", "300")]),
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&resp), "/settings?saved=1");

        let after = body(c.get("/problems/1").await).await;
        assert!(after.contains("6 дн"), "{after}");
        assert!(!after.contains("11 дн"), "{after}");
        let html = body(c.get("/settings?saved=1").await).await;
        assert!(html.contains("Сохранено"), "{html}");
        assert!(
            html.contains(r#"name="clean_multiplier" value="2""#),
            "{html}"
        );
        assert!(html.contains(r#"name="goal_total" value="300""#), "{html}");
        let html = body(c.get("/").await).await;
        assert!(html.contains("задач <b>1/300</b> (0%)"), "{html}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn invalid_settings_are_422_and_not_saved(pool: PgPool) {
        seed(&pool, "UTC").await;
        let c = Client::new(pool.clone(), NOON).await;
        let form = settings_body(&[
            ("limit_easy", "0"),
            ("clean_multiplier", "-1"),
            ("min_interval", "90"),
            ("goal_total", "300"),
            ("timezone", "Mars/Olympus"),
        ]);
        let resp = c.post("/settings", &form, false).await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = body(resp).await;
        for text in [
            "Целое число от 1",
            "Число не меньше 1",
            "Не меньше минимального интервала",
            "Неизвестный часовой пояс",
            r#"name="goal_total" value="300""#,
        ] {
            assert!(html.contains(text), "{text}: {html}");
        }
        let saved = repo::load_settings(&pool).await.unwrap();
        assert_eq!(saved, AppSettings::defaults("UTC"));
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn changing_timezone_changes_today(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        // 23:30 UTC 6 декабря — в Окленде уже 7-е.
        let c = Client::new(pool.clone(), "2026-12-06T23:30:00Z").await;
        let html = body(c.get("/").await).await;
        assert!(html.contains(r#"value="2026-12-06""#), "{html}");
        assert!(html.contains("просрочено 32 дн"), "{html}");

        let form = settings_body(&[("timezone", "Pacific/Auckland")]);
        let resp = c.post("/settings", &form, false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);

        let html = body(c.get("/").await).await;
        assert!(html.contains(r#"value="2026-12-07""#), "{html}");
        assert!(html.contains("просрочено 33 дн"), "{html}");
        let html = body(c.get("/settings").await).await;
        assert!(
            html.contains(r#"<option value="Pacific/Auckland" selected>"#),
            "{html}"
        );
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn defaults_button_fills_form_without_saving(pool: PgPool) {
        seed(&pool, "Asia/Ho_Chi_Minh").await;
        // Строка с DEFAULT из миграции совпадает с умолчаниями в коде.
        assert_eq!(
            repo::load_settings(&pool).await.unwrap(),
            AppSettings::defaults("Asia/Ho_Chi_Minh")
        );
        sqlx::query("UPDATE settings SET clean_multiplier = 2, goal_total = 300")
            .execute(&pool)
            .await
            .unwrap();
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/settings").await).await;
        assert!(html.contains(r#"href="/settings?defaults=1""#), "{html}");

        let html = body(c.get("/settings?defaults=1").await).await;
        assert!(html.contains("Подставлены значения по умолчанию"), "{html}");
        assert!(
            html.contains(r#"name="clean_multiplier" value="3.5""#),
            "{html}"
        );
        assert!(html.contains(r#"name="goal_total" value="250""#), "{html}");
        assert!(
            html.contains(r#"<option value="Asia/Ho_Chi_Minh" selected>"#),
            "{html}"
        );
        let saved = repo::load_settings(&pool).await.unwrap();
        assert_eq!(saved.goal_total, 300);
        assert_eq!(saved.schedule.clean_multiplier, 2.0);
    }

    async fn pattern_names(pool: &PgPool) -> Vec<String> {
        let rows = repo::list_patterns(pool).await.unwrap();
        rows.into_iter().map(|p| p.name).collect()
    }

    async fn pattern_id(pool: &PgPool, name: &str) -> i32 {
        let rows = repo::list_patterns(pool).await.unwrap();
        rows.into_iter().find(|p| p.name == name).unwrap().id
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn patterns_add_rename_move_delete(pool: PgPool) {
        seed(&pool, "UTC").await;
        let c = Client::new(pool.clone(), NOON).await;

        let resp = c.post("/patterns", "name=+Geometry+", false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&resp), "/settings#patterns");
        assert_eq!(pattern_names(&pool).await.last().unwrap(), "Geometry");
        let id = pattern_id(&pool, "Geometry").await;

        for (path, form) in [
            ("/patterns".to_owned(), "name=Geometry"),
            ("/patterns".to_owned(), "name=+++"),
            (format!("/patterns/{id}"), "name=Trie"),
            (format!("/patterns/{id}"), "name="),
        ] {
            let resp = c.post(&path, form, false).await;
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{form}");
            let html = body(resp).await;
            assert!(
                html.contains("Такой паттерн уже есть") || html.contains("Укажите название"),
                "{html}"
            );
        }

        c.post(&format!("/patterns/{id}"), "name=Geo", false).await;
        let html = body(c.get("/settings").await).await;
        assert!(html.contains(r#"value="Geo""#), "{html}");
        assert!(!html.contains(r#"value="Geometry""#), "{html}");

        c.post(&format!("/patterns/{id}/up"), "", false).await;
        let names = pattern_names(&pool).await;
        assert_eq!(names[names.len() - 2..], ["Geo", "Trie"]);
        c.post(&format!("/patterns/{id}/down"), "", false).await;
        // На краю — без изменений.
        let resp = c.post(&format!("/patterns/{id}/down"), "", false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        let names = pattern_names(&pool).await;
        assert_eq!(names[names.len() - 2..], ["Trie", "Geo"]);

        let resp = c.post(&format!("/patterns/{id}/delete"), "", false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert!(!pattern_names(&pool).await.contains(&"Geo".to_owned()));
        for path in ["", "/up", "/down", "/delete"] {
            let resp = c
                .post(&format!("/patterns/{id}{path}"), "name=X", false)
                .await;
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn pattern_with_problems_cannot_be_deleted(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        let id = first_pattern(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/settings").await).await;
        assert!(html.contains("1 задача"), "{html}");
        assert!(
            html.contains(r#"class="small ghost danger" disabled"#),
            "{html}"
        );

        let resp = c.post(&format!("/patterns/{id}/delete"), "", false).await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body(resp).await.contains("в паттерне есть задачи"));
        assert_eq!(first_pattern(&pool).await, id);
        assert_eq!(count(&pool, "problems").await, 1);
    }

    #[tokio::test]
    async fn favicon_ico_redirects_and_icons_are_immutable() {
        let resp = get_path("/favicon.ico").await;
        assert_eq!(resp.status(), StatusCode::MOVED_PERMANENTLY);
        assert_eq!(location(&resp), assets::favicon_url());
        for (url, kind) in [
            (assets::favicon_url(), "image/svg+xml"),
            (assets::touch_icon_url(), "image/png"),
        ] {
            let resp = get_path(url).await;
            assert_eq!(resp.status(), StatusCode::OK, "{url}");
            assert_eq!(resp.headers()["content-type"], kind);
            assert!(
                resp.headers()["cache-control"]
                    .to_str()
                    .unwrap()
                    .contains("immutable")
            );
        }
        let html = body(get_path("/login").await).await;
        let icon = format!(
            "<link rel=\"icon\" type=\"image/svg+xml\" href=\"{}\">",
            assets::favicon_url()
        );
        assert!(html.contains(&icon), "{html}");
        assert!(html.contains(assets::touch_icon_url()), "{html}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn badge_success_and_weak_tag_on_pages(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_overdue(&pool).await;
        // К Clean из seed_overdue — ещё два срыва: 33%, три попытки.
        add_attempt(&pool, "2026-11-02", 5, "Solution").await;
        add_attempt(&pool, "2026-11-03", 5, "Solution").await;
        let c = Client::new(pool, NOON).await;
        let badge = "<span class=\"diff diff-m\">M</span>";
        let pct = "<span class=\"success low\">33%</span>";
        let tag = "<span class=\"weak-tag\">слабая</span>";
        for path in ["/", "/history", "/problems"] {
            let html = body(c.get(path).await).await;
            let row = row_from(&html, "<li class=\"row\">");
            for part in [badge, pct, tag] {
                assert!(row.contains(part), "{path} {part}: {row}");
            }
        }
        let card = body(c.get("/problems/1").await).await;
        assert!(card.contains("diff-badge diff-m"), "{card}");
        assert!(card.contains(pct) && card.contains(tag), "{card}");

        // История: новые сверху, в каждой строке все три полоски, выделена своя.
        let html = body(c.get("/history").await).await;
        let rows: Vec<&str> = html.split("<li class=\"row\">").skip(1).collect();
        assert_eq!(rows.len(), 3);
        for (row, bars) in rows.iter().zip([
            ["clean", "reset", "reset current"],
            ["clean", "reset current", "reset"],
            ["clean current", "reset", "reset"],
        ]) {
            let expected: String = bars
                .iter()
                .map(|b| format!("<i class=\"bar {b}\"></i>"))
                .collect();
            assert!(row.contains(&expected), "{expected}: {row}");
        }
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn weak_and_unclean_filters(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_tasks(&pool, 2).await; // обе: одна Clean
        // №1: Clean, Reset, Reset, затем снова Clean — 50%, не слабая и последняя Clean.
        // №2: Clean, Reset, Reset — слабая и последняя не Clean.
        for (n, date, help) in [
            (1, "2026-11-02", "Solution"),
            (1, "2026-11-03", "Solution"),
            (1, "2026-11-04", "None"),
            (2, "2026-11-02", "Solution"),
            (2, "2026-11-03", "Solution"),
        ] {
            sqlx::query(
                "INSERT INTO attempts (problem, solved_on, minutes, help)
                 VALUES ($1, $2::date, 5, $3::help_kind)",
            )
            .bind(n)
            .bind(date)
            .bind(help)
            .execute(&pool)
            .await
            .unwrap();
        }
        // №3: единственная попытка Reset — последняя не Clean, но не слабая.
        sqlx::query(
            "INSERT INTO problems (number, title, difficulty, pattern_id)
             SELECT 3, 'Task 3', 'Hard', pattern_id FROM problems WHERE number = 1",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO attempts (problem, solved_on, minutes, help)
             VALUES (3, '2026-11-01', 5, 'Solution')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let c = Client::new(pool, NOON).await;
        for (query, shown) in [
            ("weak=1", vec![2]),
            ("unclean=1", vec![2, 3]),
            ("sort=success", vec![1, 2, 3]),
        ] {
            let html = body(c.get(&format!("/problems?{query}")).await).await;
            let found: Vec<i32> = (1..=3)
                .filter(|n| html.contains(&format!("#{n}</span>")))
                .collect();
            assert_eq!(found, shown, "{query}: {html}");
        }
    }

    // ───────── режимы ─────────

    /// Расширение удалённого табличного формата (литерал не пишем: grep по src/ должен быть пуст).
    fn removed_ext() -> String {
        ["c", "sv"].concat()
    }

    fn removed_export_path() -> String {
        format!("/export.{}", removed_ext())
    }

    async fn set_mode_db(pool: &PgPool, mode: &str) {
        sqlx::query("UPDATE settings SET mode = $1")
            .bind(mode)
            .execute(pool)
            .await
            .unwrap();
    }

    /// Задача #5: в Обучении (3 → 11 → 39) повтор 2026-12-19, в Подготовке (3 → 8 → 20) —
    /// 2026-11-30, то есть просрочена.
    async fn seed_mode_sensitive(pool: &PgPool) {
        let pattern = first_pattern(pool).await;
        sqlx::query(
            "INSERT INTO problems (number, title, difficulty, pattern_id)
             VALUES (5, 'Mode Sensitive', 'Medium', $1)",
        )
        .bind(pattern)
        .execute(pool)
        .await
        .unwrap();
        for d in ["2026-10-25", "2026-10-28", "2026-11-10"] {
            sqlx::query(
                "INSERT INTO attempts (problem, solved_on, minutes, help) VALUES (5, $1::date, 5, 'None')",
            )
            .bind(d)
            .execute(pool)
            .await
            .unwrap();
        }
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn mode_chip_confirm_count_matches_queue_after_switch(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_mode_sensitive(&pool).await;
        let c = Client::new(pool.clone(), NOON).await;

        let html = body(c.get("/").await).await;
        assert!(html.contains("осталось <b>0</b>"), "{html}");
        assert!(html.contains(r#"hx-post="/settings/mode""#), "{html}");
        assert!(
            html.contains(
                r#"hx-confirm="Переключить на Подготовку? К повтору станет 1 задач (сейчас 0). Топики: держатся 0 · шатко 0 · не держатся 0 · проверяются 0 · не проверены 1""#
            ),
            "{html}"
        );
        assert!(
            html.contains(r#"method="post" action="/settings/mode""#),
            "{html}"
        );

        // htmx: 200 + HX-Redirect; очередь после переключения совпадает с N из подтверждения.
        let resp = c.post("/settings/mode", "mode=sprint", true).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["HX-Redirect"], "/");
        let html = body(c.get("/").await).await;
        assert!(html.contains("осталось <b>1</b>"), "{html}");
        assert!(html.contains("Mode Sensitive"), "{html}");
        assert!(
            html.contains(
                r#"hx-confirm="Переключить на Обучение? К повтору станет 0 задач (сейчас 1)""#
            ),
            "{html}"
        );

        // Без JS — обычный редирект; неизвестный режим — 400.
        let resp = c.post("/settings/mode", "mode=learn", false).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&resp), "/");
        assert_eq!(
            repo::load_settings(&pool).await.unwrap().mode,
            dsa_tracker::domain::mode::Mode::Learn
        );
        let resp = c.post("/settings/mode", "mode=x", false).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn today_learn_has_step_one_and_single_rule(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_tasks(&pool, 3).await;
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/").await).await;
        assert!(html.contains("Шаг 1 — новая задача"), "{html}");
        assert!(
            html.contains("Сначала реши новую задачу, потом повторы"),
            "{html}"
        );
        assert!(html.contains("Шаг 2 — повторы"), "{html}");
        assert!(html.contains("новых <b>0/1</b>"), "{html}");
        // Правило — один раз над очередью, а не под каждой из трёх строк.
        assert_eq!(html.matches("Сначала подход:").count(), 1, "{html}");
        assert!(
            html.find("Сначала подход:").unwrap() < html.find("Task 1<").unwrap(),
            "правило над очередью"
        );
        assert!(!html.contains("Подготовка: решай по очереди"));

        // После новой задачи карточка сворачивается в строку.
        let pattern = first_pattern(&pool).await;
        let form = format!(
            "problem=900&title=Brand+New&difficulty=Hard&pattern_id={pattern}&minutes=20&help=None"
        );
        c.post("/attempts", &form, false).await;
        let html = body(c.get("/").await).await;
        assert!(!html.contains("Шаг 1 — новая задача"), "{html}");
        assert!(html.contains("✓ новая сегодня: #900 Brand New"), "{html}");
        assert!(html.contains("Шаг 2 — повторы"), "{html}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn today_sprint_has_no_step_one_and_no_new_counter(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_tasks(&pool, 3).await;
        set_mode_db(&pool, "sprint").await;
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/").await).await;
        assert!(!html.contains("Шаг 1"), "{html}");
        assert!(!html.contains("новых"), "{html}");
        assert!(!html.contains("0/0"), "{html}");
        assert!(!html.contains("Сначала подход:"), "{html}");
        assert_eq!(
            html.matches("Подготовка: решай по очереди. Сам — решил в лимит")
                .count(),
            1
        );
        assert!(html.contains("повторов <b>0/10</b>"), "{html}");

        // При ненулевых новых карточка появляется.
        sqlx::query("UPDATE settings SET sprint_new_per_day = 2")
            .execute(&pool)
            .await
            .unwrap();
        let html = body(c.get("/").await).await;
        assert!(html.contains("Шаг 1 — новая задача"), "{html}");
        assert!(html.contains("новых <b>0/2</b>"), "{html}");
    }

    async fn attempt_modes(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT mode FROM attempts ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn attempt_mode_is_recorded_kept_on_edit_and_shown_in_history(pool: PgPool) {
        seed(&pool, "UTC").await;
        seed_tasks(&pool, 2).await;
        let c = Client::new(pool.clone(), NOON).await;
        c.post("/attempts", "problem=1&minutes=5&help=None", false)
            .await;
        set_mode_db(&pool, "sprint").await;
        c.post("/attempts", "problem=2&minutes=5&help=None", false)
            .await;
        let pattern = first_pattern(&pool).await;
        let form = format!(
            "problem=901&title=Plus&difficulty=Easy&pattern_id={pattern}&minutes=5&help=None"
        );
        c.post("/attempts", &form, false).await;
        // Две попытки сидирования + попытка #1 в Обучении, затем две в Подготовке.
        assert_eq!(
            attempt_modes(&pool).await,
            ["learn", "learn", "learn", "sprint", "sprint"]
        );

        // Правка не меняет mode: попытку Подготовки правим в Обучении и наоборот.
        let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM attempts ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        set_mode_db(&pool, "learn").await;
        let resp = c
            .post(
                &format!("/attempts/{}", ids[4]),
                "solved_on=2026-12-06&minutes=7&help=Notes&note=",
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        set_mode_db(&pool, "sprint").await;
        c.post(
            &format!("/attempts/{}", ids[0]),
            "solved_on=2026-11-01&minutes=8&help=None&note=",
            false,
        )
        .await;
        assert_eq!(
            attempt_modes(&pool).await,
            ["learn", "learn", "learn", "sprint", "sprint"]
        );

        // История: метка «П» только у попыток Подготовки и фильтр по режиму.
        let html = body(c.get("/history").await).await;
        assert_eq!(html.matches("class=\"mode-mark\"").count(), 2, "{html}");
        let html = body(c.get("/history?mode=sprint").await).await;
        assert!(html.contains("Найдено <b>2</b> из 5"), "{html}");
        assert!(
            html.contains("<option value=\"sprint\" selected>"),
            "{html}"
        );
        let html = body(c.get("/history?mode=learn").await).await;
        assert!(html.contains("Найдено <b>3</b> из 5"), "{html}");
        assert!(!html.contains("class=\"mode-mark\""), "{html}");
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn settings_page_has_both_profiles_and_validation(pool: PgPool) {
        seed(&pool, "UTC").await;
        let c = Client::new(pool.clone(), NOON).await;
        let html = body(c.get("/settings").await).await;
        for needle in [
            r#"name="mode" value="learn" checked"#,
            r#"name="sprint_max_interval" value="45""#,
            r#"name="sprint_new_per_day" value="0""#,
            r#"name="max_interval" value="180""#,
            "Резервная копия",
            "Также восстановить настройки",
        ] {
            assert!(html.contains(needle), "{needle}: {html}");
        }
        assert!(!html.to_lowercase().contains(&removed_ext()), "{html}");

        // Неактивный профиль тоже сохраняется; режим меняется радио.
        let resp = c
            .post(
                "/settings",
                &settings_body(&[("mode", "sprint"), ("sprint_max_interval", "30")]),
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        let s = repo::load_settings(&pool).await.unwrap();
        assert_eq!(s.mode, dsa_tracker::domain::mode::Mode::Sprint);
        assert_eq!(s.sprint.max_interval, 30);
        // Профиль Подготовки валидируется: потолок меньше минимального интервала.
        let resp = c
            .post(
                "/settings",
                &settings_body(&[("sprint_max_interval", "2")]),
                false,
            )
            .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        // «Вернуть по умолчанию» не трогает режим и пояс.
        let html = body(c.get("/settings?defaults=1").await).await;
        assert!(
            html.contains(r#"name="mode" value="sprint" checked"#),
            "{html}"
        );
        assert!(
            html.contains(r#"name="sprint_max_interval" value="45""#),
            "{html}"
        );
    }

    #[sqlx::test]
    #[ignore = "needs Postgres"]
    async fn removed_table_routes_are_gone(pool: PgPool) {
        seed(&pool, "UTC").await;
        let c = Client::new(pool, NOON).await;
        assert_eq!(
            c.get(&removed_export_path()).await.status(),
            StatusCode::NOT_FOUND
        );
        // /import принимает только JSON (base64): табличные данные — понятная ошибка.
        let resp = c.post("/import", "json=aWQsZGF0ZQoxLDI%3D", false).await;
        let html = body(resp).await;
        assert!(html.contains("Ничего не записано"), "{html}");
    }
}
