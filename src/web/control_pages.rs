//! Контрольные задачи (SPEC §5б): добавление, карточка и удаление.

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};

use super::problem_pages::ProblemForm;
use super::{AppState, Fail, internal, is_htmx, parse_problem_fields, render};
use dsa_tracker::domain::mode::effective_params;
use dsa_tracker::domain::queue::{difficulty_css, difficulty_letter, last_note};
use dsa_tracker::domain::topic::{TopicState, result_css, result_label};
use dsa_tracker::export::format_date;
use dsa_tracker::problems::{ControlResult, control_result, pattern_state, slugify};
use dsa_tracker::repo::{self, NewProblem, PatternRow, ProblemInfo, load_controls, load_settings};

/// Поля формы новой контрольной. Всё строками.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct ControlForm {
    number: String,
    title: String,
    difficulty: String,
    pattern_id: String,
}

impl ControlForm {
    fn diff_is(&self, v: &str) -> bool {
        self.difficulty == v
    }
    fn pat_is(&self, id: &i32) -> bool {
        self.pattern_id == id.to_string()
    }
}

#[derive(Template)]
#[template(path = "control_new.html")]
struct ControlNewPage {
    active: &'static str,
    patterns: Vec<PatternRow>,
    form: ControlForm,
    error: Option<String>,
    /// Задача с таким номером уже есть — ссылка на её карточку.
    existing: Option<i32>,
}

async fn render_new(
    state: &AppState,
    form: ControlForm,
    error: Option<String>,
    existing: Option<i32>,
) -> Response {
    let patterns = match repo::list_patterns(&state.pool).await {
        Ok(p) => p,
        Err(e) => return internal(&e.to_string()),
    };
    let status = if error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    let page = ControlNewPage {
        active: "problems",
        patterns,
        form,
        error,
        existing,
    };
    (status, render(page)).into_response()
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct NewQuery {
    pattern_id: String,
}

pub(super) async fn new_form(State(state): State<AppState>, Query(q): Query<NewQuery>) -> Response {
    let form = ControlForm {
        pattern_id: q.pattern_id,
        ..Default::default()
    };
    render_new(&state, form, None, None).await
}

pub(super) async fn create(
    State(state): State<AppState>,
    Form(form): Form<ControlForm>,
) -> Response {
    let Some(number) = form.number.trim().parse::<i32>().ok().filter(|n| *n >= 1) else {
        let error = "Номер задачи — целое число от 1".to_owned();
        return render_new(&state, form, Some(error), None).await;
    };
    let patterns = match repo::list_patterns(&state.pool).await {
        Ok(p) => p,
        Err(e) => return internal(&e.to_string()),
    };
    let fields = parse_problem_fields(&form.title, &form.difficulty, &form.pattern_id, &patterns);
    let (title, difficulty, pattern_id) = match fields {
        Ok(f) => f,
        Err(e) => return render_new(&state, form, Some(e), None).await,
    };
    let problem = NewProblem {
        number,
        title,
        difficulty,
        pattern_id,
    };
    match repo::create_control(&state.pool, &problem).await {
        Ok(()) => Redirect::to(&format!("/problems/{number}")).into_response(),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            let error = format!(
                "Задача #{number} уже есть: контрольной может быть только незнакомая задача"
            );
            render_new(&state, form, Some(error), Some(number)).await
        }
        Err(e) => internal(&e.to_string()),
    }
}

/// Значения формы попытки на карточке.
#[derive(Default)]
pub(super) struct CardInput {
    pub minutes: String,
    pub note: String,
    pub solved_on: String,
}

/// Ошибки карточки: у формы попытки и у формы задачи свои.
#[derive(Default)]
pub(super) struct CardState {
    pub input: CardInput,
    pub attempt_error: Option<String>,
    /// Введённое в форму «Задача»; `None` — из БД.
    pub problem_form: Option<ProblemForm>,
    pub error: Option<String>,
}

struct CardAttempt {
    date: String,
    minutes: i32,
    label: &'static str,
    css: &'static str,
    retake: bool,
    note: String,
    edit_url: String,
}

#[derive(Template)]
#[template(path = "control.html")]
struct ControlPage {
    active: &'static str,
    number: i32,
    title: String,
    letter: &'static str,
    difficulty_css: &'static str,
    pattern: String,
    leetcode: Option<String>,
    result: Option<ControlResult>,
    result_date: String,
    topic: TopicState,
    note: Option<String>,
    attempts: Vec<CardAttempt>,
    input: CardInput,
    attempt_error: Option<String>,
    patterns: Vec<PatternRow>,
    form: ProblemForm,
    auto_slug: String,
    error: Option<String>,
    is_control: bool,
}

/// Карточка контрольной `info`; открывается и без попыток.
async fn card_page(
    state: &AppState,
    info: ProblemInfo,
    cs: CardState,
) -> Result<Option<ControlPage>, Fail> {
    let settings = load_settings(&state.pool).await?;
    let today = state.today(&settings)?;
    let limits = effective_params(&settings).schedule;
    let controls = load_controls(&state.pool).await?;
    let Some(c) = controls.iter().find(|c| c.number == info.number) else {
        return Ok(None);
    };
    let limit = limits.limit(c.difficulty);
    let attempts = c
        .attempts
        .iter()
        .enumerate()
        .map(|(i, a)| CardAttempt {
            date: format_date(a.solved_on),
            minutes: a.minutes,
            label: result_label(a.help, a.minutes, limit),
            css: result_css(a.help, a.minutes, limit),
            retake: i > 0,
            note: a.note.clone().unwrap_or_default(),
            edit_url: format!("/attempts/{}/edit?ret=/problems/{}", a.id, c.number),
        })
        .collect();
    let result = control_result(c, &limits);
    let mut input = cs.input;
    if input.solved_on.is_empty() {
        input.solved_on = today.to_string();
    }
    let form = cs
        .problem_form
        .unwrap_or_else(|| ProblemForm::from_info(&info));
    Ok(Some(ControlPage {
        active: "problems",
        number: info.number,
        auto_slug: slugify(&info.title),
        leetcode: dsa_tracker::problems::leetcode_url(info.slug.as_deref(), &info.title),
        title: info.title,
        letter: difficulty_letter(info.difficulty),
        difficulty_css: difficulty_css(info.difficulty),
        result_date: result
            .as_ref()
            .map(|r| format_date(r.date))
            .unwrap_or_default(),
        result,
        topic: pattern_state(&controls, &info.pattern, &limits),
        pattern: info.pattern,
        note: last_note(&c.attempts).map(str::to_owned),
        attempts,
        input,
        attempt_error: cs.attempt_error,
        patterns: repo::list_patterns(&state.pool).await?,
        form,
        error: cs.error,
        is_control: true,
    }))
}

/// Ответ с карточкой контрольной; с ошибкой — 422.
pub(super) async fn card(state: &AppState, info: ProblemInfo, cs: CardState) -> Response {
    let status = if cs.attempt_error.is_some() || cs.error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    match card_page(state, info, cs).await {
        Ok(Some(page)) => (status, render(page)).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "Задача не найдена").into_response(),
        Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
    }
}

/// Удаляет контрольную вместе с попытками; задачи из списка так не удаляются.
pub(super) async fn delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(n): Path<i32>,
) -> Response {
    match repo::delete_control(&state.pool, n).await {
        Ok(true) if is_htmx(&headers) => {
            ([("hx-redirect", "/problems")], StatusCode::OK).into_response()
        }
        Ok(true) => Redirect::to("/problems").into_response(),
        Ok(false) => match repo::get_problem(&state.pool, n).await {
            Ok(Some(_)) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "Удалить целиком можно только контрольную",
            )
                .into_response(),
            Ok(None) => (StatusCode::NOT_FOUND, "Задача не найдена").into_response(),
            Err(e) => internal(&e.to_string()),
        },
        Err(e) => internal(&e.to_string()),
    }
}
