use sqlx::PgPool;

/// Создаёт строку настроек (id = 1), если её ещё нет. Существующую не трогает.
pub async fn ensure_settings(pool: &PgPool, timezone: &str) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO settings (id, timezone) VALUES (1, $1) ON CONFLICT (id) DO NOTHING",
        timezone
    )
    .execute(pool)
    .await?;
    Ok(())
}
