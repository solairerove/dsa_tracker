//! Контрольные задачи целиком, через HTTP (SPEC §5б). Нужен Postgres.

use axum::http::{StatusCode, header};
use dsa_tracker::import::{apply_import, parse_json};
use sqlx::PgPool;

use super::tests::{Client, NOON, body, first_pattern, location, seed};

const FIXTURE: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixture.json"));

/// Задача с попытками `(дата, минуты, help)` в первом паттерне; Medium, лимит 25.
async fn add(pool: &PgPool, number: i32, kind: &str, attempts: &[(&str, i32, &str)]) {
    sqlx::query(
        "INSERT INTO problems (number, title, difficulty, pattern_id, kind)
         VALUES ($1, 'Task ' || $1, 'Medium',
                 (SELECT id FROM patterns ORDER BY sort_order LIMIT 1), $2)",
    )
    .bind(number)
    .bind(kind)
    .execute(pool)
    .await
    .unwrap();
    for (date, minutes, help) in attempts {
        sqlx::query(
            "INSERT INTO attempts (problem, solved_on, minutes, help)
             VALUES ($1, $2::date, $3, $4::help_kind)",
        )
        .bind(number)
        .bind(date)
        .bind(minutes)
        .bind(help)
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn page(c: &Client, path: &str) -> String {
    let resp = c.get(path).await;
    assert_eq!(resp.status(), StatusCode::OK, "{path}");
    body(resp).await
}

async fn scalar(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn attempt_id(pool: &PgPool, number: i32) -> i64 {
    sqlx::query_scalar("SELECT max(id) FROM attempts WHERE problem = $1")
        .bind(number)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Всё, кроме сводки топиков в подтверждении чипа: она и должна меняться.
fn without_topics(html: &str) -> String {
    match html.find(". Топики:") {
        Some(a) => {
            let b = a + html[a..].find('"').unwrap();
            format!("{}{}", &html[..a], &html[b..])
        }
        None => html.to_owned(),
    }
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn controls_do_not_touch_queue_on_fixture(pool: PgPool) {
    seed(&pool, "UTC").await;
    apply_import(&pool, &parse_json(FIXTURE).unwrap(), false)
        .await
        .unwrap();
    let c = Client::new(pool.clone(), NOON).await;
    let mut before = Vec::new();
    for mode in ["learn", "sprint"] {
        c.post("/settings/mode", &format!("mode={mode}"), false)
            .await;
        before.push(without_topics(&page(&c, "/").await));
    }

    add(&pool, 9001, "control", &[]).await;
    add(&pool, 9002, "control", &[("2026-11-01", 5, "None")]).await;
    add(&pool, 9003, "control", &[("2026-11-02", 5, "Solution")]).await;

    for (mode, before) in ["learn", "sprint"].into_iter().zip(before) {
        c.post("/settings/mode", &format!("mode={mode}"), false)
            .await;
        assert_eq!(without_topics(&page(&c, "/").await), before, "{mode}");
    }
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn undo_keeps_control_and_deletes_list_problem(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 1, "list", &[("2026-12-06", 5, "None")]).await;
    add(&pool, 2, "control", &[("2026-12-06", 5, "None")]).await;
    let c = Client::new(pool.clone(), NOON).await;
    for n in [1, 2] {
        let id = attempt_id(&pool, n).await;
        let resp = c.post(&format!("/attempts/{id}/delete"), "", true).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
    assert_eq!(scalar(&pool, "SELECT count(*) FROM attempts").await, 0);
    assert_eq!(
        scalar(&pool, "SELECT sum(number)::bigint FROM problems").await,
        2,
        "осталась только контрольная"
    );
    let html = page(&c, "/problems/2").await;
    assert!(html.contains("ждёт"), "{html}");
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn control_moves_to_list_only_with_attempts(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 1, "control", &[("2026-11-01", 5, "None")]).await;
    add(&pool, 2, "control", &[]).await;
    let c = Client::new(pool.clone(), NOON).await;
    let pattern = first_pattern(&pool).await;
    let edit = |title: &str| {
        format!("title={title}&difficulty=Medium&pattern_id={pattern}&kind=list&slug=")
    };

    let resp = c.post("/problems/2", &edit("Waiting"), false).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(resp).await;
    assert!(html.contains("Сначала запиши попытку"), "{html}");
    assert!(html.contains("Контрольная</span>"), "{html}");

    assert!(page(&c, "/problems").await.contains("проверка 1 из 2"));
    let resp = c.post("/problems/1", &edit("Moved"), false).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let today = page(&c, "/").await;
    assert!(today.contains("Moved"), "в очереди: {today}");
    assert!(today.contains("задач <b>1/250</b>"), "{today}");
    let list = page(&c, "/problems").await;
    assert!(list.contains("не проверен"), "{list}");
    // Расписание — по всем прежним попыткам.
    assert!(page(&c, "/problems/1").await.contains("<dd>3 дн</dd>"));
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn list_moves_to_control_and_first_attempt_counts(pool: PgPool) {
    seed(&pool, "UTC").await;
    // Первая попытка провальная, последняя чистая.
    add(
        &pool,
        1,
        "list",
        &[("2026-10-01", 5, "Solution"), ("2026-10-02", 5, "None")],
    )
    .await;
    add(&pool, 2, "control", &[("2026-11-01", 5, "None")]).await;
    let c = Client::new(pool.clone(), NOON).await;
    assert!(page(&c, "/").await.contains("задач <b>1/250</b>"));

    let pattern = first_pattern(&pool).await;
    let form = format!("title=Task+1&difficulty=Medium&pattern_id={pattern}&kind=control&slug=");
    let card = page(&c, "/problems/1").await;
    assert!(
        card.contains("Контрольная уходит из ротации и из цели"),
        "{card}"
    );
    let resp = c.post("/problems/1", &form, false).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    let today = page(&c, "/").await;
    assert!(today.contains("задач <b>0/250</b>"), "{today}");
    assert!(!today.contains("Task 1"), "{today}");
    let list = page(&c, "/problems").await;
    assert!(list.contains(">шатко<"), "не «держится»: {list}");
    let card = page(&c, "/problems/1").await;
    assert!(
        card.contains("В списке задача попадает в ротацию и в цель"),
        "{card}"
    );
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn problems_page_shows_both_blocks_chip_and_search(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 1, "list", &[("2026-11-01", 5, "None")]).await;
    add(
        &pool,
        500,
        "control",
        &[("2026-11-01", 5, "None"), ("2026-11-05", 5, "None")],
    )
    .await;
    add(&pool, 600, "control", &[("2026-11-03", 30, "None")]).await;
    add(&pool, 900, "control", &[]).await;
    let c = Client::new(pool.clone(), NOON).await;

    let html = page(&c, "/problems").await;
    for want in [
        "Топики: держатся 0 · шатко 1 · не держатся 0 · проверяются 0 · не проверены 0",
        "topic-chip shaky\">шатко<",
        "В ротации (1)",
        "Контрольные (3)",
        "можно дальше, позже возьми ещё одну",
        "+ контрольная",
        "Увидел сам",
        "Сам, но долго",
        "перерешано 1 раз<",
        "ждёт",
        "задач 1 · Clean 100%",
        "Показано <b>1</b> из 1 · контрольных 3",
    ] {
        assert!(html.contains(want), "{want}: {html}");
    }
    // Сначала ждущие, потом использованные — свежие сверху.
    let at = |s: &str| html.find(s).unwrap();
    assert!(at("Task 900") < at("Task 600") && at("Task 600") < at("Task 500"));

    let found = page(&c, "/problems?q=600").await;
    assert!(
        found.contains("Показано <b>0</b> из 1 · контрольных 1"),
        "{found}"
    );
    assert!(found.contains("Task 600") && !found.contains("Ничего не найдено"));

    let none = page(&c, "/problems?q=nothing").await;
    assert!(none.contains("Ничего не найдено"), "{none}");

    let due = page(&c, "/problems?due=1").await;
    assert!(due.contains("Task 1") && !due.contains("Task 900"), "{due}");
    assert!(!due.contains("Контрольные ("), "{due}");
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn control_is_added_without_attempts_and_number_is_unique(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 1, "list", &[("2026-11-01", 5, "None")]).await;
    let c = Client::new(pool.clone(), NOON).await;
    let pattern = first_pattern(&pool).await;

    let form = page(&c, &format!("/controls/new?pattern_id={pattern}")).await;
    assert!(
        form.contains(&format!("value=\"{pattern}\" selected")),
        "{form}"
    );

    let body_of = |n: i32| format!("number={n}&title=Unseen&difficulty=Easy&pattern_id={pattern}");
    let resp = c.post("/controls", &body_of(1), false).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(resp).await;
    assert!(html.contains("Задача #1 уже есть"), "{html}");
    assert!(html.contains("href=\"/problems/1\""), "{html}");

    let resp = c.post("/controls", &body_of(7), false).await;
    assert_eq!(location(&resp), "/problems/7");
    let card = page(&c, "/problems/7").await;
    for want in [
        "Контрольная</span>",
        "ждёт",
        "не проверен",
        "возьми 2 контрольные",
        "Минут до подхода",
        "Увидел сам",
        "С подсказкой",
        "Не увидел",
        "триггер → инвариант → почему",
        "Удалить контрольную",
    ] {
        assert!(card.contains(want), "{want}: {card}");
    }
    assert!(!card.contains("влияет только первая попытка"), "{card}");
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn only_first_attempt_counts_on_card(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 7, "control", &[]).await;
    let c = Client::new(pool.clone(), NOON).await;

    let resp = c
        .post(
            "/attempts",
            "problem=7&card=1&minutes=10&help=Solution&note=idea&solved_on=2026-12-01",
            false,
        )
        .await;
    assert_eq!(location(&resp), "/problems/7");
    let resp = c
        .post("/attempts", "problem=7&card=1&minutes=5&help=None", false)
        .await;
    assert_eq!(location(&resp), "/problems/7");

    let card = page(&c, "/problems/7").await;
    assert!(
        card.contains("<span class=\"grade reset\">Не увидел</span> · 10 мин · 01.12.2026"),
        "{card}"
    );
    assert!(card.contains("влияет только первая попытка"), "{card}");
    assert!(card.contains("проверка 1 из 2"), "{card}");
    assert!(card.contains("повторно"), "{card}");
    // Заметка в форме пустая.
    assert!(card.contains("почему\"></textarea>"), "{card}");
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn card_form_errors_stay_on_the_card(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 7, "control", &[]).await;
    let c = Client::new(pool.clone(), NOON).await;
    for (form, error, kept) in [
        (
            "minutes=&help=None&note=my+idea",
            "Минуты — целое число",
            ">my idea</textarea>",
        ),
        (
            "minutes=-3&help=None",
            "Минуты — целое число",
            "value=\"-3\"",
        ),
        (
            "minutes=4&help=None&solved_on=oops",
            "Дата — в формате",
            "value=\"oops\"",
        ),
    ] {
        let resp = c
            .post("/attempts", &format!("problem=7&card=1&{form}"), false)
            .await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{form}");
        let html = body(resp).await;
        assert!(html.contains(error), "{form}: {html}");
        assert!(html.contains(kept), "{form}: {html}");
        assert!(html.contains("Минут до подхода"), "{form}: {html}");
        assert!(!html.contains("Новая попытка"), "{form}: {html}");
    }
    assert_eq!(scalar(&pool, "SELECT count(*) FROM attempts").await, 0);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn only_control_can_be_deleted_whole(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 1, "list", &[("2026-11-01", 5, "None")]).await;
    add(&pool, 7, "control", &[("2026-11-01", 5, "None")]).await;
    let c = Client::new(pool.clone(), NOON).await;
    assert!(
        !page(&c, "/problems/1")
            .await
            .contains("Удалить контрольную")
    );

    let resp = c.post("/problems/1/delete", "", false).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let resp = c.post("/problems/7/delete", "", true).await;
    assert_eq!(resp.headers()["hx-redirect"], "/problems");
    assert_eq!(scalar(&pool, "SELECT count(*) FROM problems").await, 1);
    assert_eq!(scalar(&pool, "SELECT count(*) FROM attempts").await, 1);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn history_marks_controls_and_filters_by_kind(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 1, "list", &[("2026-11-01", 5, "None")]).await;
    add(
        &pool,
        7,
        "control",
        &[("2026-11-02", 5, "Notes"), ("2026-11-03", 5, "None")],
    )
    .await;
    let c = Client::new(pool.clone(), NOON).await;

    let all = page(&c, "/history").await;
    assert!(all.contains("Найдено <b>3</b>"), "{all}");
    let controls = page(&c, "/history?kind=control").await;
    for want in [
        "Найдено <b>2</b>",
        "title=\"Контрольная\">К</span>",
        "С подсказкой",
        "Увидел сам",
        "повторно",
    ] {
        assert!(controls.contains(want), "{want}: {controls}");
    }
    assert!(
        !controls.contains(" дн</span>"),
        "без интервала: {controls}"
    );
    assert!(!controls.contains("удалится"), "{controls}");
    for path in ["/history?kind=list", "/history?grade=Clean"] {
        let html = page(&c, path).await;
        assert!(html.contains("Найдено <b>1</b>"), "{path}: {html}");
        assert!(!html.contains(">К</span>"), "{path}: {html}");
    }

    let id = attempt_id(&pool, 7).await;
    let edit = page(&c, &format!("/attempts/{id}/edit")).await;
    assert!(edit.contains(">Увидел сам</option>"), "{edit}");
    let resp = c
        .post(
            &format!("/attempts/{id}"),
            "minutes=40&help=None&solved_on=2026-11-03&note=&back=",
            false,
        )
        .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert!(page(&c, "/history").await.contains("Сам, но долго"));
    let resp = c
        .post(&format!("/attempts/{id}/delete"), "back=", false)
        .await;
    assert_eq!(resp.headers()[header::LOCATION], "/history");
    assert_eq!(scalar(&pool, "SELECT count(*) FROM attempts").await, 2);
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn plus_form_today_and_mode_confirm(pool: PgPool) {
    seed(&pool, "UTC").await;
    add(&pool, 7, "control", &[("2026-11-01", 5, "None")]).await;
    sqlx::query("UPDATE attempts SET note = 'spoiler'")
        .execute(&pool)
        .await
        .unwrap();
    let c = Client::new(pool.clone(), NOON).await;

    let api = page(&c, "/api/problems/7").await;
    assert!(api.contains("\"kind\":\"control\""), "{api}");
    assert!(api.contains("\"last_note\":null"), "{api}");
    let form = page(&c, "/attempts/new?problem=7").await;
    assert!(
        form.contains("Это контрольная: результат пойдёт в оценку топика</p>"),
        "{form}"
    );
    assert!(form.contains(">Не увидел</button>"), "{form}");
    assert!(!form.contains("spoiler"), "{form}");

    let resp = c
        .post("/attempts", "problem=7&minutes=12&help=Notes", false)
        .await;
    assert_eq!(location(&resp), "/problems/7");

    let today = page(&c, "/").await;
    for want in [
        "Сделано сегодня (1)",
        "контрольная</span>",
        "С подсказкой",
        "Отменить",
        "повторов <b>0/5</b>",
        "новых <b>0/1</b>",
        "задач <b>0/250</b>",
        "Топики: держатся 0 · шатко 0 · не держатся 0 · проверяются 1 · не проверены 0",
    ] {
        assert!(today.contains(want), "{want}: {today}");
    }
    assert!(!today.contains("повтор через"), "{today}");

    // В сторону Обучения текст прежний.
    c.post("/settings/mode", "mode=sprint", false).await;
    let today = page(&c, "/").await;
    assert!(today.contains("Переключить на Обучение?"), "{today}");
    assert!(!today.contains("Топики:"), "{today}");
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn topics_are_collapsed_until_search_or_filter(pool: PgPool) {
    seed(&pool, "UTC").await;
    // Просрочена, слабая и с последней не Clean: видна под каждым фильтром.
    add(
        &pool,
        1,
        "list",
        &[
            ("2026-10-01", 5, "Solution"),
            ("2026-10-02", 5, "Solution"),
            ("2026-10-03", 5, "Solution"),
        ],
    )
    .await;
    let c = Client::new(pool, NOON).await;
    let closed = "<details class=\"block group\">";
    let open = "<details class=\"block group\" open>";
    for path in ["/problems", "/problems?sort=due", "/problems?q=+"] {
        let html = page(&c, path).await;
        assert!(
            html.contains(closed) && !html.contains(open),
            "{path}: {html}"
        );
    }
    for query in ["q=1", "due=1", "weak=1", "unclean=1"] {
        let html = page(&c, &format!("/problems?{query}")).await;
        assert!(
            html.contains(open) && !html.contains(closed),
            "{query}: {html}"
        );
    }
}

#[sqlx::test]
#[ignore = "needs Postgres"]
async fn import_of_only_new_control_has_button(pool: PgPool) {
    seed(&pool, "UTC").await;
    let pattern: String =
        sqlx::query_scalar("SELECT name FROM patterns ORDER BY sort_order LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    let file = serde_json::json!({
        "format_version": 3,
        "patterns": [{"id": 1, "name": pattern}],
        "problems": [{"number": 7, "title": "Unseen", "difficulty": "Easy",
                      "pattern_id": 1, "kind": "control"}],
        "attempts": [],
    })
    .to_string();
    let c = Client::new(pool.clone(), NOON).await;
    let preview = async || {
        let resp = c.upload("/import/preview", &file).await;
        assert_eq!(resp.status(), StatusCode::OK);
        body(resp).await
    };

    let html = preview().await;
    assert!(html.contains("Новых задач: <b>1</b>"), "{html}");
    assert!(html.contains(">Импортировать</button>"), "{html}");

    let json = html
        .split_once("name=\"json\" value=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .unwrap()
        .0
        .replace('+', "%2B")
        .replace('/', "%2F")
        .replace('=', "%3D");
    let resp = c.post("/import", &format!("json={json}"), false).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(page(&c, "/problems/7").await.contains("ждёт"));

    let html = preview().await;
    assert!(html.contains("Нечего импортировать"), "{html}");
    assert!(!html.contains(">Импортировать</button>"), "{html}");
}
