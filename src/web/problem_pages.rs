//! Список задач (SPEC §7.3) и карточка задачи (§7.4).

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};

use super::control_pages::{self, CardState};
use super::{AppState, Fail, difficulty_name, internal, parse_problem_fields, render};
use dsa_tracker::domain::mode::effective_params;
use dsa_tracker::domain::names::help_name;
use dsa_tracker::domain::queue::{
    difficulty_css, difficulty_letter, grade_css, grade_name, last_note as latest_note,
};
use dsa_tracker::domain::schedule::{Grade, Status, status};
use dsa_tracker::domain::success::Track;
use dsa_tracker::domain::topic::TopicState;
use dsa_tracker::export::format_date;
use dsa_tracker::problems::{
    ControlRow, ProblemFilter, Sort, build_groups, leetcode_url, repeat_label, slugify,
    topics_summary,
};
use dsa_tracker::repo::{
    self, PatternRow, ProblemEdit, ProblemInfo, ProblemKind, ProblemState, load_controls,
    load_problem_states, load_settings,
};

/// Фильтры и сортировка списка в query. Неизвестные значения игнорируются.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct ListQuery {
    sort: String,
    due: String,
    weak: String,
    unclean: String,
    q: String,
}

impl ListQuery {
    fn sort_by(&self) -> Sort {
        match self.sort.as_str() {
            "due" => Sort::Due,
            "weak" => Sort::Weakness,
            "success" => Sort::Success,
            _ => Sort::Number,
        }
    }
    fn is_sort(&self, v: &str) -> bool {
        self.sort == v
    }
    fn due_only(&self) -> bool {
        !self.due.is_empty()
    }
    fn weak_only(&self) -> bool {
        !self.weak.is_empty()
    }
    fn unclean_only(&self) -> bool {
        !self.unclean.is_empty()
    }
    fn filtered(&self) -> bool {
        self.due_only() || self.weak_only() || self.unclean_only() || !self.q.trim().is_empty()
    }
}

struct RowView {
    number: i32,
    title: String,
    letter: &'static str,
    difficulty_css: &'static str,
    track: Track,
    grade: &'static str,
    grade_css: &'static str,
    label: String,
    overdue: bool,
}

struct ControlView {
    number: i32,
    title: String,
    url: Option<String>,
    letter: &'static str,
    difficulty_css: &'static str,
    /// Подпись и цвет результата первой попытки; `None` — ждёт.
    result: Option<(&'static str, &'static str)>,
    details: String,
}

impl From<ControlRow> for ControlView {
    fn from(r: ControlRow) -> Self {
        let details = r.result.as_ref().map_or_else(String::new, |x| {
            let mut s = format!("{} мин · {}", x.minutes, format_date(x.date));
            if x.retakes > 0 {
                let times = match (x.retakes % 10, x.retakes % 100) {
                    (2..=4, h) if !(12..=14).contains(&h) => "раза",
                    _ => "раз",
                };
                s.push_str(&format!(" · перерешано {} {times}", x.retakes));
            }
            s
        });
        Self {
            number: r.number,
            url: leetcode_url(r.slug.as_deref(), &r.title),
            title: r.title,
            letter: difficulty_letter(r.difficulty),
            difficulty_css: difficulty_css(r.difficulty),
            result: r.result.map(|x| (x.label, x.css)),
            details,
        }
    }
}

struct GroupView {
    pattern: String,
    /// Для ссылки «+ контрольная».
    pattern_id: i32,
    state: TopicState,
    controls: Vec<ControlView>,
    total: usize,
    clean_pct: u32,
    due: usize,
    rows: Vec<RowView>,
}

#[derive(Template)]
#[template(path = "problems.html")]
struct ProblemsPage {
    active: &'static str,
    q: ListQuery,
    groups: Vec<GroupView>,
    shown: usize,
    all: usize,
    shown_controls: usize,
    summary: String,
    /// Фильтры по расписанию и оценкам прячут блоки контрольных.
    hide_controls: bool,
}

async fn list_page(state: &AppState, q: ListQuery) -> Result<ProblemsPage, Fail> {
    let settings = load_settings(&state.pool).await?;
    let today = state.today(&settings)?;
    let states = load_problem_states(&state.pool, &settings).await?;
    let controls = load_controls(&state.pool).await?;
    let limits = effective_params(&settings).schedule;
    let patterns = repo::list_patterns(&state.pool).await?;
    let names: Vec<&str> = patterns.iter().map(|p| p.name.as_str()).collect();
    let filter = ProblemFilter {
        due_only: q.due_only(),
        weak_only: q.weak_only(),
        unclean_only: q.unclean_only(),
        q: q.q.clone(),
    };
    let groups: Vec<GroupView> = build_groups(
        &states,
        &controls,
        &limits,
        &names,
        today,
        &filter,
        q.sort_by(),
    )
    .into_iter()
    .map(|g| GroupView {
        pattern_id: patterns
            .iter()
            .find(|p| p.name == g.pattern)
            .map_or(0, |p| p.id),
        state: g.state,
        controls: g.controls.into_iter().map(ControlView::from).collect(),
        pattern: g.pattern,
        total: g.total,
        clean_pct: g.clean_pct,
        due: g.due,
        rows: g
            .rows
            .into_iter()
            .map(|r| RowView {
                number: r.number,
                title: r.title,
                letter: difficulty_letter(r.difficulty),
                difficulty_css: difficulty_css(r.difficulty),
                track: Track::new(&r.grades, None),
                grade: grade_name(r.last_grade),
                grade_css: grade_css(r.last_grade),
                label: repeat_label(r.days_left),
                overdue: r.days_left < 0,
            })
            .collect(),
    })
    .collect();
    Ok(ProblemsPage {
        active: "problems",
        shown: groups.iter().map(|g| g.rows.len()).sum(),
        all: states.len(),
        shown_controls: groups.iter().map(|g| g.controls.len()).sum(),
        summary: topics_summary(&states, &controls, &limits),
        hide_controls: filter.hides_controls(),
        q,
        groups,
    })
}

pub(super) async fn list(State(state): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    match list_page(&state, q).await {
        Ok(page) => render(page),
        Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
    }
}

/// Поля формы задачи.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(super) struct ProblemForm {
    /// Пусто — тип не меняется.
    pub(super) kind: String,
    pub(super) title: String,
    pub(super) difficulty: String,
    pub(super) pattern_id: String,
    pub(super) slug: String,
}

impl ProblemForm {
    pub(super) fn from_info(info: &ProblemInfo) -> Self {
        Self {
            kind: info.kind.as_str().to_owned(),
            title: info.title.clone(),
            difficulty: difficulty_name(info.difficulty).to_owned(),
            pattern_id: info.pattern_id.to_string(),
            slug: info.slug.clone().unwrap_or_default(),
        }
    }
    pub(super) fn kind_is(&self, v: &str) -> bool {
        self.kind == v
    }
    pub(super) fn diff_is(&self, v: &str) -> bool {
        self.difficulty == v
    }
    pub(super) fn pat_is(&self, id: &i32) -> bool {
        self.pattern_id == id.to_string()
    }
}

/// Пусто — `None` (slug вычисляется из названия); иначе только `a-z0-9-`.
fn parse_slug(s: &str) -> Result<Option<String>, String> {
    let slug = s.trim().to_ascii_lowercase();
    if slug.is_empty() {
        return Ok(None);
    }
    let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if slug.len() > 200 || !slug.chars().all(valid) {
        return Err("Slug — только латиница, цифры и дефис (часть адреса после /problems/)".into());
    }
    Ok(Some(slug))
}

struct CardAttempt {
    date: String,
    minutes: i32,
    help: &'static str,
    grade: &'static str,
    grade_css: &'static str,
    interval: i32,
    note: String,
    edit_url: String,
}

#[derive(Template)]
#[template(path = "problem.html")]
struct ProblemPage {
    active: &'static str,
    number: i32,
    title: String,
    letter: &'static str,
    difficulty_css: &'static str,
    track: Track,
    pattern: String,
    /// `None`, если из названия slug не получается.
    leetcode: Option<String>,
    interval: i32,
    due: String,
    status: String,
    overdue: bool,
    note: Option<String>,
    attempts: Vec<CardAttempt>,
    patterns: Vec<PatternRow>,
    form: ProblemForm,
    auto_slug: String,
    error: Option<String>,
    is_control: bool,
}

fn attempts_view(p: &ProblemState) -> Vec<CardAttempt> {
    p.attempts
        .iter()
        .zip(&p.steps)
        .map(|(a, s)| CardAttempt {
            date: format_date(a.solved_on),
            minutes: a.minutes,
            help: help_name(a.help),
            grade: grade_name(s.grade),
            grade_css: grade_css(s.grade),
            interval: s.interval,
            note: a.note.clone().unwrap_or_default(),
            edit_url: format!("/attempts/{}/edit?ret=/problems/{}", a.id, p.number),
        })
        .collect()
}

/// `None`, если задачи нет. `form` — введённое пользователем (при ошибке), иначе из БД.
async fn card_page(
    state: &AppState,
    number: i32,
    form: Option<ProblemForm>,
    error: Option<String>,
) -> Result<Option<ProblemPage>, Fail> {
    let Some(info) = repo::get_problem(&state.pool, number).await? else {
        return Ok(None);
    };
    let settings = load_settings(&state.pool).await?;
    let today = state.today(&settings)?;
    let states = load_problem_states(&state.pool, &settings).await?;
    let Some(p) = states.iter().find(|p| p.number == number) else {
        return Ok(None);
    };
    let Some(last) = p.steps.last() else {
        return Ok(None);
    };
    let days_left = (p.due - today).whole_days();
    let status = match status(p.due, today, settings.soon_days) {
        Status::Overdue => format!("Просрочено {} дн", -days_left),
        Status::Today => "Сегодня".to_owned(),
        Status::Soon => format!("Скоро, через {days_left} дн"),
        Status::Scheduled => format!("Запланировано, через {days_left} дн"),
    };
    let auto_slug = slugify(&info.title);
    let leetcode = leetcode_url(info.slug.as_deref(), &info.title);
    let form = form.unwrap_or_else(|| ProblemForm::from_info(&info));
    Ok(Some(ProblemPage {
        active: "problems",
        number,
        title: info.title,
        letter: difficulty_letter(info.difficulty),
        difficulty_css: difficulty_css(info.difficulty),
        track: Track::new(
            &p.steps.iter().map(|s| s.grade).collect::<Vec<Grade>>(),
            None,
        ),
        pattern: info.pattern,
        leetcode,
        interval: last.interval,
        due: format_date(p.due),
        status,
        overdue: days_left < 0,
        note: latest_note(&p.attempts).map(str::to_owned),
        attempts: attempts_view(p),
        patterns: repo::list_patterns(&state.pool).await?,
        form,
        auto_slug,
        error,
        is_control: false,
    }))
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Задача не найдена").into_response()
}

pub(super) async fn card(State(state): State<AppState>, Path(n): Path<i32>) -> Response {
    match repo::get_problem(&state.pool, n).await {
        Ok(Some(p)) if p.kind.is_control() => {
            return control_pages::card(&state, p, CardState::default()).await;
        }
        Ok(_) => {}
        Err(e) => return internal(&e.to_string()),
    }
    match card_page(&state, n, None, None).await {
        Ok(Some(page)) => render(page),
        Ok(None) => not_found(),
        Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
    }
}

/// `Ok(false)` — задачи нет.
async fn save_problem(state: &AppState, number: i32, form: &ProblemForm) -> Result<bool, Fail> {
    let Some(current) = repo::get_problem(&state.pool, number).await? else {
        return Ok(false);
    };
    let patterns = repo::list_patterns(&state.pool).await?;
    let (title, difficulty, pattern_id) =
        parse_problem_fields(&form.title, &form.difficulty, &form.pattern_id, &patterns)
            .map_err(Fail::Invalid)?;
    let kind = match form.kind.as_str() {
        "" => current.kind,
        k => ProblemKind::parse(k).ok_or_else(|| Fail::Invalid("Выберите тип".into()))?,
    };
    let edit = ProblemEdit {
        kind,
        title,
        difficulty,
        pattern_id,
        slug: parse_slug(&form.slug).map_err(Fail::Invalid)?,
    };
    if !repo::update_problem(&state.pool, number, &edit).await? {
        // Задача есть, значит отказ из-за перевода в список без попыток.
        return Err(Fail::Invalid("Сначала запиши попытку".into()));
    }
    Ok(true)
}

/// 422 с той карточкой, какая есть у задачи сейчас.
async fn invalid_card(state: &AppState, n: i32, form: ProblemForm, msg: String) -> Response {
    match repo::get_problem(&state.pool, n).await {
        Ok(Some(p)) if p.kind.is_control() => {
            let cs = CardState {
                problem_form: Some(form),
                error: Some(msg),
                ..Default::default()
            };
            control_pages::card(state, p, cs).await
        }
        Ok(_) => match card_page(state, n, Some(form), Some(msg)).await {
            Ok(Some(page)) => (StatusCode::UNPROCESSABLE_ENTITY, render(page)).into_response(),
            Ok(None) => not_found(),
            Err(Fail::Invalid(m) | Fail::Internal(m)) => internal(&m),
        },
        Err(e) => internal(&e.to_string()),
    }
}

pub(super) async fn update(
    State(state): State<AppState>,
    Path(n): Path<i32>,
    Form(form): Form<ProblemForm>,
) -> Response {
    match save_problem(&state, n, &form).await {
        Ok(true) => Redirect::to(&format!("/problems/{n}")).into_response(),
        Ok(false) => not_found(),
        Err(Fail::Invalid(msg)) => invalid_card(&state, n, form, msg).await,
        Err(Fail::Internal(m)) => internal(&m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_input_is_validated() {
        assert_eq!(parse_slug("  "), Ok(None));
        assert_eq!(parse_slug(" Powx-N "), Ok(Some("powx-n".into())));
        for bad in ["a b", "../x", "https://leetcode.com/problems/x/", "ё"] {
            assert!(parse_slug(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn list_query_ignores_unknown_sort() {
        let q = |sort: &str| ListQuery {
            sort: sort.into(),
            ..Default::default()
        };
        assert_eq!(q("due").sort_by(), Sort::Due);
        assert_eq!(q("weak").sort_by(), Sort::Weakness);
        assert_eq!(q("zzz").sort_by(), Sort::Number);
        assert!(!q("due").filtered());
    }
}
