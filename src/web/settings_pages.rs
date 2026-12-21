//! «Настройки»: параметры расписания и паттерны (SPEC §7.5).

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};

use super::{AppState, internal, render};
use dsa_tracker::domain::mode::Mode;
use dsa_tracker::repo::{self, AppSettings, DeletePattern, PatternUsage, load_settings};
use dsa_tracker::settings_form::{Direction, FieldErrors, SettingsForm, timezones};

const PATTERN_NAME_MAX: usize = 100;

struct Field {
    name: &'static str,
    label: &'static str,
    hint: &'static str,
    value: String,
    /// Дробное поле (`inputmode="decimal"`).
    decimal: bool,
    error: Option<String>,
}

struct FieldGroup {
    title: &'static str,
    /// Пояснение под заголовком (для профилей режимов).
    hint: &'static str,
    /// Профиль выбранного режима.
    active: bool,
    fields: Vec<Field>,
}

/// Подписи и подсказки — SPEC, приложение A.
fn field_groups(form: &SettingsForm, errors: &FieldErrors) -> Vec<FieldGroup> {
    let field = |name, label, hint, value: &String, decimal| Field {
        name,
        label,
        hint,
        value: value.clone(),
        decimal,
        error: errors.get(name).cloned(),
    };
    let f = form;
    vec![
        FieldGroup {
            title: "Лимиты времени, мин (дольше — Reset)",
            hint: "",
            active: false,
            fields: vec![
                field("limit_easy", "Easy", "", &f.limit_easy, false),
                field("limit_medium", "Medium", "", &f.limit_medium, false),
                field("limit_hard", "Hard", "", &f.limit_hard, false),
            ],
        },
        FieldGroup {
            title: "Интервалы (общие для обоих режимов)",
            hint: "",
            active: false,
            fields: vec![
                field(
                    "min_interval",
                    "Минимальный интервал, дн",
                    "",
                    &f.min_interval,
                    false,
                ),
                field(
                    "reset_interval",
                    "Интервал после полного сброса, дн",
                    "при Solution",
                    &f.reset_interval,
                    false,
                ),
                field(
                    "notes_divider",
                    "Делитель за Notes",
                    "ступенька вниз",
                    &f.notes_divider,
                    true,
                ),
            ],
        },
        FieldGroup {
            title: "Цель",
            hint: "",
            active: false,
            fields: vec![
                field("soon_days", "«Скоро», дн", "", &f.soon_days, false),
                field("goal_total", "Цель, задач", "", &f.goal_total, false),
            ],
        },
    ]
}

/// Два блока профилей: Обучение и Подготовка. Неактивный тоже редактируется.
fn profile_groups(form: &SettingsForm, errors: &FieldErrors) -> Vec<FieldGroup> {
    let field = |name, label, hint, value: &String, decimal| Field {
        name,
        label,
        hint,
        value: value.clone(),
        decimal,
        error: errors.get(name).cloned(),
    };
    let f = form;
    let learn = Mode::Learn.as_str() == f.mode;
    vec![
        FieldGroup {
            title: "Обучение",
            hint: "На годы: длинные интервалы, мало задач в день, сначала новая задача, потом повторы. Оценка — про понимание подхода, а не про память.",
            active: learn,
            fields: vec![
                field(
                    "max_interval",
                    "Максимальный интервал, дн",
                    "",
                    &f.max_interval,
                    false,
                ),
                field(
                    "clean_multiplier",
                    "Множитель за Clean",
                    "",
                    &f.clean_multiplier,
                    true,
                ),
                field(
                    "clean_multiplier_hard",
                    "Множитель за Clean (Hard)",
                    "",
                    &f.clean_multiplier_hard,
                    true,
                ),
                field(
                    "max_repeats_per_day",
                    "Повторов в день максимум",
                    "остальное переносится",
                    &f.max_repeats_per_day,
                    false,
                ),
                field(
                    "new_per_day",
                    "Новых в день",
                    "цель для счётчика",
                    &f.new_per_day,
                    false,
                ),
            ],
        },
        FieldGroup {
            title: "Подготовка",
            hint: "Спринт за 1–3 месяца до собеседования: короткие интервалы, много повторов, новые не обязательны. Решение по памяти считается.",
            active: !learn,
            fields: vec![
                field(
                    "sprint_max_interval",
                    "Максимальный интервал, дн",
                    "",
                    &f.sprint_max_interval,
                    false,
                ),
                field(
                    "sprint_clean_multiplier",
                    "Множитель за Clean",
                    "",
                    &f.sprint_clean_multiplier,
                    true,
                ),
                field(
                    "sprint_clean_multiplier_hard",
                    "Множитель за Clean (Hard)",
                    "",
                    &f.sprint_clean_multiplier_hard,
                    true,
                ),
                field(
                    "sprint_max_repeats_per_day",
                    "Повторов в день максимум",
                    "остальное переносится",
                    &f.sprint_max_repeats_per_day,
                    false,
                ),
                field(
                    "sprint_new_per_day",
                    "Новых в день",
                    "0 — новые не обязательны",
                    &f.sprint_new_per_day,
                    false,
                ),
            ],
        },
    ]
}

/// Ошибка у поля паттернов: `id = None` — форма добавления.
struct PatternError {
    id: Option<i32>,
    /// Что ввёл пользователь.
    value: String,
    message: String,
}

struct PatternItem {
    id: i32,
    /// Значение поля имени (после ошибки — введённое).
    name: String,
    problems: i64,
    /// «N задач» в нужной форме.
    problems_label: String,
    first: bool,
    last: bool,
    error: Option<String>,
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    active: &'static str,
    groups: Vec<FieldGroup>,
    profiles: Vec<FieldGroup>,
    mode: String,
    mode_error: Option<String>,
    zones: Vec<String>,
    timezone: String,
    timezone_error: Option<String>,
    invalid: bool,
    /// Форма заполнена значениями по умолчанию, но не сохранена.
    defaults: bool,
    saved: bool,
    patterns: Vec<PatternItem>,
    new_name: String,
    new_error: Option<String>,
}

#[derive(Default)]
struct PageState {
    /// `None` — показать сохранённые настройки.
    form: Option<SettingsForm>,
    errors: FieldErrors,
    defaults: bool,
    saved: bool,
    pattern_error: Option<PatternError>,
}

fn problems_label(n: i64) -> String {
    let word = match (n % 10, n % 100) {
        (_, 11..=14) => "задач",
        (1, _) => "задача",
        (2..=4, _) => "задачи",
        _ => "задач",
    };
    format!("{n} {word}")
}

fn pattern_items(rows: Vec<PatternUsage>, error: Option<&PatternError>) -> Vec<PatternItem> {
    let count = rows.len();
    rows.into_iter()
        .enumerate()
        .map(|(i, p)| {
            let error = error.filter(|e| e.id == Some(p.id));
            PatternItem {
                id: p.id,
                name: error.map_or(p.name, |e| e.value.clone()),
                problems: p.problems,
                problems_label: problems_label(p.problems),
                first: i == 0,
                last: i + 1 == count,
                error: error.map(|e| e.message.clone()),
            }
        })
        .collect()
}

async fn page(state: &AppState, status: StatusCode, ps: PageState) -> Response {
    let settings = match load_settings(&state.pool).await {
        Ok(s) => s,
        Err(e) => return internal(&e.to_string()),
    };
    let patterns = match repo::list_pattern_usage(&state.pool).await {
        Ok(p) => p,
        Err(e) => return internal(&e.to_string()),
    };
    let form = ps.form.unwrap_or_else(|| {
        if ps.defaults {
            // Оба профиля и общие поля — по умолчанию; режим и пояс не трогаем.
            SettingsForm::from(&AppSettings {
                mode: settings.mode,
                ..AppSettings::defaults(settings.timezone.clone())
            })
        } else {
            SettingsForm::from(&settings)
        }
    });
    let mut zones = timezones();
    // Пояс из APP_TZ может отсутствовать в списке — не подменять его молча первым.
    if !zones.contains(&settings.timezone) {
        zones.insert(0, settings.timezone.clone());
    }
    let add_error = ps.pattern_error.as_ref().filter(|e| e.id.is_none());
    let new_name = add_error.map(|e| e.value.clone()).unwrap_or_default();
    let new_error = add_error.map(|e| e.message.clone());
    let mut resp = render(SettingsPage {
        active: "settings",
        groups: field_groups(&form, &ps.errors),
        profiles: profile_groups(&form, &ps.errors),
        mode: form.mode.clone(),
        mode_error: ps.errors.get("mode").cloned(),
        zones,
        timezone: form.timezone.clone(),
        timezone_error: ps.errors.get("timezone").cloned(),
        invalid: !ps.errors.is_empty(),
        defaults: ps.defaults,
        saved: ps.saved,
        patterns: pattern_items(patterns, ps.pattern_error.as_ref()),
        new_name,
        new_error,
    });
    *resp.status_mut() = status;
    resp
}

#[derive(serde::Deserialize)]
pub(super) struct SettingsQuery {
    saved: Option<String>,
    defaults: Option<String>,
}

pub(super) async fn show(
    State(state): State<AppState>,
    Query(q): Query<SettingsQuery>,
) -> Response {
    let ps = PageState {
        saved: q.saved.is_some(),
        defaults: q.defaults.is_some(),
        ..Default::default()
    };
    page(&state, StatusCode::OK, ps).await
}

pub(super) async fn save(
    State(state): State<AppState>,
    Form(form): Form<SettingsForm>,
) -> Response {
    // Текущий пояс допустим всегда: он уже сохранён и показан в списке.
    let current = match load_settings(&state.pool).await {
        Ok(s) => s.timezone,
        Err(e) => return internal(&e.to_string()),
    };
    let mut zones = timezones();
    zones.push(current);
    match form.parse(&zones) {
        Ok(settings) => match repo::update_settings(&state.pool, &settings).await {
            Ok(()) => Redirect::to("/settings?saved=1").into_response(),
            Err(e) => internal(&e.to_string()),
        },
        Err(errors) => {
            let ps = PageState {
                form: Some(form),
                errors,
                ..Default::default()
            };
            page(&state, StatusCode::UNPROCESSABLE_ENTITY, ps).await
        }
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct PatternForm {
    name: String,
}

fn parse_pattern_name(s: &str) -> Result<&str, &'static str> {
    let name = s.trim();
    if name.is_empty() {
        Err("Укажите название")
    } else if name.chars().count() > PATTERN_NAME_MAX {
        Err("Название слишком длинное (до 100 символов)")
    } else {
        Ok(name)
    }
}

fn to_patterns() -> Response {
    Redirect::to("/settings#patterns").into_response()
}

fn no_pattern() -> Response {
    (StatusCode::NOT_FOUND, "Паттерн не найден").into_response()
}

async fn pattern_error(
    state: &AppState,
    id: Option<i32>,
    value: String,
    message: impl Into<String>,
) -> Response {
    let ps = PageState {
        pattern_error: Some(PatternError {
            id,
            value,
            message: message.into(),
        }),
        ..Default::default()
    };
    page(state, StatusCode::UNPROCESSABLE_ENTITY, ps).await
}

fn is_duplicate(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(e) if e.is_unique_violation())
}

const DUPLICATE: &str = "Такой паттерн уже есть";

pub(super) async fn add_pattern(
    State(state): State<AppState>,
    Form(form): Form<PatternForm>,
) -> Response {
    let name = match parse_pattern_name(&form.name) {
        Ok(n) => n,
        Err(m) => return pattern_error(&state, None, form.name.clone(), m).await,
    };
    match repo::add_pattern(&state.pool, name).await {
        Ok(()) => to_patterns(),
        Err(e) if is_duplicate(&e) => {
            pattern_error(&state, None, form.name.clone(), DUPLICATE).await
        }
        Err(e) => internal(&e.to_string()),
    }
}

pub(super) async fn rename_pattern(
    State(state): State<AppState>,
    Path(id): Path<i32>,
    Form(form): Form<PatternForm>,
) -> Response {
    let name = match parse_pattern_name(&form.name) {
        Ok(n) => n,
        Err(m) => return pattern_error(&state, Some(id), form.name.clone(), m).await,
    };
    match repo::rename_pattern(&state.pool, id, name).await {
        Ok(true) => to_patterns(),
        Ok(false) => no_pattern(),
        Err(e) if is_duplicate(&e) => {
            pattern_error(&state, Some(id), form.name.clone(), DUPLICATE).await
        }
        Err(e) => internal(&e.to_string()),
    }
}

async fn move_by(state: &AppState, id: i32, dir: Direction) -> Response {
    match repo::move_pattern(&state.pool, id, dir).await {
        Ok(true) => to_patterns(),
        Ok(false) => no_pattern(),
        Err(e) => internal(&e.to_string()),
    }
}

pub(super) async fn pattern_up(State(state): State<AppState>, Path(id): Path<i32>) -> Response {
    move_by(&state, id, Direction::Up).await
}

pub(super) async fn pattern_down(State(state): State<AppState>, Path(id): Path<i32>) -> Response {
    move_by(&state, id, Direction::Down).await
}

pub(super) async fn delete_pattern(State(state): State<AppState>, Path(id): Path<i32>) -> Response {
    match repo::delete_pattern(&state.pool, id).await {
        Ok(DeletePattern::Deleted) => to_patterns(),
        Ok(DeletePattern::NotFound) => no_pattern(),
        Ok(DeletePattern::InUse) => {
            let name = match repo::list_patterns(&state.pool).await {
                Ok(p) => p.into_iter().find(|p| p.id == id).map(|p| p.name),
                Err(e) => return internal(&e.to_string()),
            };
            let message = "Нельзя удалить: в паттерне есть задачи";
            pattern_error(&state, Some(id), name.unwrap_or_default(), message).await
        }
        Err(e) => internal(&e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problems_label_agrees_with_number() {
        for (n, label) in [
            (1, "1 задача"),
            (3, "3 задачи"),
            (5, "5 задач"),
            (11, "11 задач"),
            (14, "14 задач"),
            (21, "21 задача"),
            (104, "104 задачи"),
        ] {
            assert_eq!(problems_label(n), label);
        }
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct ModeForm {
    mode: String,
}

/// Переключение режима с экрана «Сегодня». htmx получает `HX-Redirect`, обычная форма — 303.
pub(super) async fn set_mode(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Form(form): Form<ModeForm>,
) -> Response {
    let Some(mode) = dsa_tracker::domain::mode::Mode::parse(&form.mode) else {
        return (StatusCode::BAD_REQUEST, "Неизвестный режим").into_response();
    };
    if let Err(e) = repo::set_mode(&state.pool, mode).await {
        return internal(&e.to_string());
    }
    if headers.contains_key("hx-request") {
        return (StatusCode::OK, [("HX-Redirect", "/")]).into_response();
    }
    Redirect::to("/").into_response()
}
