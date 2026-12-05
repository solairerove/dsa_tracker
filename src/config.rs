use anyhow::{Context, Result, bail};

pub const MIN_SECRET_LEN: usize = 32;

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub port: u16,
    pub app_password: String,
    pub session_secret: String,
    pub app_tz: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("port", &self.port)
            .field("app_tz", &self.app_tz)
            .finish_non_exhaustive()
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let required = |k: &str| -> Result<String> {
            match get(k) {
                Some(v) if !v.is_empty() => Ok(v),
                _ => bail!("{k} is not set"),
            }
        };

        let database_url = required("DATABASE_URL")?;
        let app_password = required("APP_PASSWORD")?;
        let session_secret = required("SESSION_SECRET")?;
        if session_secret.len() < MIN_SECRET_LEN {
            bail!(
                "SESSION_SECRET must be at least {MIN_SECRET_LEN} bytes (got {}); generate one with `openssl rand -hex 32`",
                session_secret.len()
            );
        }

        let port = match get("PORT") {
            Some(p) if !p.is_empty() => p
                .parse()
                .with_context(|| format!("PORT must be a port number, got '{p}'"))?,
            _ => 8080,
        };

        let app_tz = get("APP_TZ")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "UTC".to_owned());
        validate_tz(&app_tz)?;

        Ok(Self {
            database_url,
            port,
            app_password,
            session_secret,
            app_tz,
        })
    }
}

pub fn validate_tz(name: &str) -> Result<()> {
    jiff::tz::TimeZone::get(name).map(|_| ()).map_err(|_| {
        anyhow::anyhow!("APP_TZ: unknown IANA time zone '{name}' (e.g. Asia/Ho_Chi_Minh)")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(overrides: &[(&str, &str)]) -> Result<Config> {
        let mut env: HashMap<String, String> = [
            ("DATABASE_URL", "postgres://x"),
            ("APP_PASSWORD", "pw"),
            ("SESSION_SECRET", "0123456789abcdef0123456789abcdef"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        for (k, v) in overrides {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        Config::from_lookup(|k| env.get(k).cloned())
    }

    #[test]
    fn defaults() {
        let c = cfg(&[]).unwrap();
        assert_eq!(c.port, 8080);
        assert_eq!(c.app_tz, "UTC");
    }

    #[test]
    fn short_secret_rejected() {
        let err = cfg(&[("SESSION_SECRET", "short")]).unwrap_err();
        assert!(err.to_string().contains("at least 32 bytes"), "{err}");
    }

    #[test]
    fn valid_tz_accepted() {
        let c = cfg(&[("APP_TZ", "Asia/Ho_Chi_Minh"), ("PORT", "3000")]).unwrap();
        assert_eq!(c.app_tz, "Asia/Ho_Chi_Minh");
        assert_eq!(c.port, 3000);
    }

    #[test]
    fn unknown_tz_rejected() {
        let err = cfg(&[("APP_TZ", "Mars/Olympus_Mons")]).unwrap_err();
        assert!(err.to_string().contains("unknown IANA time zone"), "{err}");
    }

    #[test]
    fn missing_password_rejected() {
        assert!(cfg(&[("APP_PASSWORD", "")]).is_err());
    }
}
