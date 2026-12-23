//! Best-effort secret redaction for logs and JSON error bodies.
//!
//! Covers known env values, common auth headers, and sensitive assignment keys
//! (OIDC / Notion / AI / tokens) so accidental echoes never reach operators.

/// Env keys whose *values* must never appear in logs or error bodies.
const SECRET_ENV_KEYS: &[&str] = &[
    "UPDATE_TOKEN",
    "UPDATER_GATEWAY_SECRET",
    "JWT_SECRET",
    "POSTGRES_PASSWORD",
    "PERSONA_DB_PASSWORD",
    "FEDERATION_DB_PASSWORD",
    "GITHUB_TOKEN",
    "MYRIAD_SETUP_SECRET",
    "MYRIAD_BOOTSTRAP_TOKEN",
    "DATABASE_URL",
    "OIDC_CLIENT_SECRET",
    "OAUTH_CLIENT_SECRET",
    "GITHUB_CLIENT_SECRET",
    "NOTION_TOKEN",
    "NOTION_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "AI_API_KEY",
    "QQ_BOT_APP_SECRET",
    "TELEGRAM_BOT_TOKEN",
    "DISCORD_BOT_TOKEN",
    "FEISHU_BOT_APP_SECRET",
];

/// `key=value` / JSON-ish keys to blank after the separator (case-insensitive match on key).
const SECRET_ASSIGNMENT_KEYS: &[&str] = &[
    "password",
    "token",
    "access_token",
    "refresh_token",
    "client_secret",
    "api_key",
    "apikey",
    "authorization",
    "setup_secret",
    "notion_token",
    "openai_api_key",
    "anthropic_api_key",
    "gemini_api_key",
    "app_secret",
    "qq_bot_app_secret",
    "telegram_bot_token",
    "discord_bot_token",
    "feishu_bot_app_secret",
    "clientSecret",
];

/// Redact known secrets from `input`. Safe on every error / log path.
pub fn redact_secrets(input: &str) -> String {
    let mut out = input.to_string();
    for key in SECRET_ENV_KEYS {
        if let Ok(val) = std::env::var(key) {
            let val = val.trim();
            // Short values create false positives; require a real secret-sized span.
            if val.len() >= 8 && out.contains(val) {
                out = out.replace(val, &format!("[{key}_REDACTED]"));
            }
        }
    }
    for prefix in [
        "Authorization:",
        "authorization:",
        "AUTHORIZATION:",
        "\"Authorization\":",
        "\"authorization\":",
        "\"AUTHORIZATION\":",
        "'Authorization':",
        "'authorization':",
        "'AUTHORIZATION':",
        "Proxy-Authorization:",
        "proxy-authorization:",
        "PROXY-AUTHORIZATION:",
    ] {
        out = redact_line_remainder(&out, prefix);
    }
    // Also catch standalone bearer values and internal capability headers.
    out = redact_pattern(&out, "Bearer ");
    out = redact_pattern(&out, "X-Update-Token:");
    out = redact_pattern(&out, "X-Updater-Gateway-Secret:");
    out = redact_pattern(&out, "X-Setup-Secret:");
    out = redact_pattern(&out, "X-Bootstrap-Token:");
    for key in SECRET_ASSIGNMENT_KEYS {
        out = redact_kv_assignment(&out, key);
    }
    // The rig API's keys (`mrk_` + 12 + `_` + 43 base62) and Figure Studio's
    // (`mfs_` + 64 hex).
    for prefix in ["mrk_", "mfs_"] {
        out = redact_keys(&out, prefix);
    }
    out
}

/// The keys that start with `prefix` wherever they appear, prefix and all, so
/// a key echoed into a message never reaches a log.
fn redact_keys(input: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(prefix) {
        let after = &rest[idx + prefix.len()..];
        let body = prefix_len_while(after, |c| c.is_ascii_alphanumeric() || c == '_');
        out.push_str(&rest[..idx]);
        if body >= 12 {
            out.push_str(prefix);
            out.push_str("[REDACTED]");
        } else {
            out.push_str(&rest[idx..idx + prefix.len() + body]);
        }
        rest = &after[body..];
    }
    out.push_str(rest);
    out
}

fn redact_pattern(input: &str, prefix: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let pref_lower = prefix.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut rest_lower = lower.as_str();
    while let Some(idx) = rest_lower.find(&pref_lower) {
        out.push_str(&rest[..idx]);
        out.push_str(prefix);
        let after = &rest[idx + prefix.len()..];
        let after_l = &rest_lower[idx + pref_lower.len()..];
        let trim_start = prefix_len_while(after, char::is_whitespace);
        out.push_str(&after[..trim_start]);
        let token_part = &after[trim_start..];
        let token_len = prefix_len_while(token_part, |c| {
            !c.is_whitespace() && c != '"' && c != '\'' && c != ',' && c != '}'
        });
        if token_len > 0 {
            out.push_str("[REDACTED]");
        }
        rest = &token_part[token_len..];
        rest_lower = &after_l[trim_start + token_len..];
    }
    out.push_str(rest);
    out
}

fn redact_kv_assignment(input: &str, key: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let lower = input.to_ascii_lowercase();
    let needle = format!("{}=", key.to_ascii_lowercase());
    let mut rest = input;
    let mut rest_lower = lower.as_str();
    while let Some(idx) = rest_lower.find(&needle) {
        out.push_str(&rest[..idx + needle.len()]);
        let after = &rest[idx + needle.len()..];
        let after_l = &rest_lower[idx + needle.len()..];
        let val_len = prefix_len_while(after, |c| {
            !c.is_whitespace() && c != '&' && c != '"' && c != '\'' && c != ','
        });
        if val_len > 0 {
            out.push_str("[REDACTED]");
        }
        rest = &after[val_len..];
        rest_lower = &after_l[val_len..];
    }
    out.push_str(rest);
    out
}

fn redact_line_remainder(input: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(index) = rest.find(prefix) {
        let value_start = index + prefix.len();
        out.push_str(&rest[..value_start]);
        out.push_str("[REDACTED]");
        let after = &rest[value_start..];
        let line_end = after.find('\n').unwrap_or(after.len());
        rest = &after[line_end..];
    }
    out.push_str(rest);
    out
}

fn prefix_len_while(input: &str, predicate: impl Fn(char) -> bool) -> usize {
    input
        .char_indices()
        .find_map(|(index, character)| (!predicate(character)).then_some(index))
        .unwrap_or(input.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figure_studio_keys_are_redacted() {
        let key = format!("mfs_{}", "0a".repeat(32));
        let r = redact_secrets(&format!("https://site.example#{key} was refused"));
        assert_eq!(r, "https://site.example#mfs_[REDACTED] was refused");
        assert_eq!(
            redact_secrets("a code has mfs_ in it"),
            "a code has mfs_ in it"
        );
    }

    #[test]
    fn redacts_rig_api_keys_anywhere() {
        let key = format!("mrk_{}_{}", "Ab3".repeat(4), "z9".repeat(21) + "q");
        let r = redact_secrets(&format!("refused key={key}, and {key}"));
        assert!(!r.contains(&key[4..]), "{r}");
        assert_eq!(r.matches("mrk_[REDACTED]").count(), 2, "{r}");
        // A mention of the prefix alone is left as it is.
        assert_eq!(
            redact_secrets("keys start with mrk_ then"),
            "keys start with mrk_ then"
        );
    }

    #[test]
    fn redacts_bearer() {
        let r = redact_secrets("fail Authorization: Bearer supersecrettoken99");
        assert!(!r.contains("supersecrettoken99"));
        assert!(r.contains("[REDACTED]"));
    }

    #[test]
    fn redacts_bootstrap_header_pattern() {
        let r = redact_secrets("header X-Setup-Secret: abcdefghijklmnop");
        assert!(!r.contains("abcdefghijklmnop"));
        assert!(r.contains("[REDACTED]"));
    }

    #[test]
    fn redacts_complete_authorization_values_and_non_ascii_assignments() {
        for value in [
            "Authorization: Basic dXNlcjpwYXNz",
            r#"{"Authorization":"Digest username=\"u\", response=\"secret\""}"#,
            "Authorization: AWS4-HMAC Credential=x, Signature=secret",
            "token=秘密",
        ] {
            let redacted = redact_secrets(value);
            assert!(!redacted.contains("dXNlcjpwYXNz"), "{redacted}");
            assert!(!redacted.contains("response="), "{redacted}");
            assert!(!redacted.contains("Signature="), "{redacted}");
            assert!(!redacted.contains("秘密"), "{redacted}");
            assert!(redacted.contains("[REDACTED]"), "{redacted}");
        }
    }

    #[test]
    fn redacts_oidc_and_ai_assignment_keys() {
        let r = redact_secrets(
            "client_secret=super-secret-oidc-value api_key=sk-live-abcdefgh refresh_token=rtok12345678",
        );
        assert!(!r.contains("super-secret-oidc-value"));
        assert!(!r.contains("sk-live-abcdefgh"));
        assert!(!r.contains("rtok12345678"));
        assert!(r.contains("client_secret=[REDACTED]"));
        assert!(r.contains("api_key=[REDACTED]"));
        assert!(r.contains("refresh_token=[REDACTED]"));
        let qq = redact_secrets(
            "qq_bot_app_secret=super-secret-qq-value clientSecret=also-secret-value",
        );
        assert!(!qq.contains("super-secret-qq-value"));
        assert!(!qq.contains("also-secret-value"));
        let telegram = redact_secrets("telegram_bot_token=123456:super-secret-telegram-token");
        assert!(!telegram.contains("super-secret-telegram-token"));
        let discord = redact_secrets("discord_bot_token=MTk4.super-secret-discord-token");
        assert!(!discord.contains("super-secret-discord-token"));
        let feishu = redact_secrets("feishu_bot_app_secret=super-secret-feishu-value");
        assert!(!feishu.contains("super-secret-feishu-value"));
    }

    #[test]
    fn redacts_env_value_when_present() {
        // SAFETY: test-only; serial tests in this crate don't race env mutation.
        const KEY: &str = "JWT_SECRET";
        const VAL: &str = "test-jwt-secret-value-xyz";
        // Use a unique value unlikely to collide with the host env's real JWT_SECRET.
        let prev = std::env::var(KEY).ok();
        unsafe { std::env::set_var(KEY, VAL) };
        let r = redact_secrets(&format!("boom token was {VAL} in body"));
        if let Some(p) = prev {
            unsafe { std::env::set_var(KEY, p) };
        } else {
            unsafe { std::env::remove_var(KEY) };
        }
        assert!(!r.contains(VAL), "secret value must not leak: {r}");
        assert!(r.contains("[JWT_SECRET_REDACTED]"), "got: {r}");
    }

    #[test]
    fn redacts_worker_db_passwords_when_present() {
        const KEY: &str = "PERSONA_DB_PASSWORD";
        const VAL: &str = "test-persona-db-password-xyz";
        let prev = std::env::var(KEY).ok();
        unsafe { std::env::set_var(KEY, VAL) };
        let r = redact_secrets(&format!("role login used {VAL}"));
        if let Some(p) = prev {
            unsafe { std::env::set_var(KEY, p) };
        } else {
            unsafe { std::env::remove_var(KEY) };
        }
        assert!(!r.contains(VAL), "secret value must not leak: {r}");
        assert!(r.contains("[PERSONA_DB_PASSWORD_REDACTED]"), "got: {r}");
    }
}
