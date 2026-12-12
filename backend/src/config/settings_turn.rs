//! Tests that change the process's settings (`GLOBAL_DYNAMIC_CONFIG`) take
//! turns, and put back what they changed, field by field.

use super::DynamicConfig;
use crate::GLOBAL_DYNAMIC_CONFIG;

/// The turn at the process's settings: a test changes them only while it
/// holds it, so one never reads a switch another set for itself. Taken by
/// `SettingsTurn`. A test that also takes
/// `turn_keyforms::together::JOB_TESTS` takes that first.
pub(crate) static DYNAMIC_CONFIG_TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type PutBack = Box<dyn FnOnce(&mut DynamicConfig) + Send>;

/// A test's turn at the process's settings, held while this lives. The
/// fields set through it go back to what they were: awaited in `put_back`,
/// or when it is dropped without (the test panicked), and only then is the
/// turn let go. Nothing else is written back, so a field changed meanwhile
/// by the code under test keeps its change unless this set it too.
#[must_use = "the turn ends, and its fields go back, when this is dropped"]
pub(crate) struct SettingsTurn {
    put_back: Vec<PutBack>,
    turn: Option<tokio::sync::MutexGuard<'static, ()>>,
}

impl SettingsTurn {
    /// Wait for the turn.
    pub(crate) async fn take() -> Self {
        Self {
            put_back: Vec::new(),
            turn: Some(DYNAMIC_CONFIG_TURN.lock().await),
        }
    }

    /// `field` set to `value` until the turn ends.
    pub(crate) async fn set<T: Send + 'static>(
        &mut self,
        field: fn(&mut DynamicConfig) -> &mut T,
        value: T,
    ) {
        let before = std::mem::replace(field(&mut *GLOBAL_DYNAMIC_CONFIG.write().await), value);
        self.put_back
            .push(Box::new(move |config| *field(config) = before));
    }

    /// Her switches (`merope_enabled`, `pro_enabled`) on until the turn ends.
    pub(crate) async fn her_on(&mut self) {
        self.set(|config| &mut config.merope_enabled, true).await;
        self.set(|config| &mut config.pro_enabled, true).await;
    }

    /// The fields put back now, then the turn let go.
    pub(crate) async fn put_back(mut self) {
        let mut config = GLOBAL_DYNAMIC_CONFIG.write().await;
        Self::undo(&mut self.put_back, &mut config);
    }

    /// Latest first, so a field set twice ends as it was before the first.
    fn undo(put_back: &mut Vec<PutBack>, config: &mut DynamicConfig) {
        while let Some(undo) = put_back.pop() {
            undo(config);
        }
    }
}

impl Drop for SettingsTurn {
    fn drop(&mut self) {
        if self.put_back.is_empty() {
            return;
        }
        // Not put back (the test panicked). The settings' lock may be held
        // by a reader for a moment: then a thread outside the runtime waits
        // for it, holding the turn until the fields are back.
        if let Ok(mut config) = GLOBAL_DYNAMIC_CONFIG.try_write() {
            Self::undo(&mut self.put_back, &mut config);
            return;
        }
        let mut put_back = std::mem::take(&mut self.put_back);
        let turn = self.turn.take();
        std::thread::spawn(move || {
            Self::undo(&mut put_back, &mut GLOBAL_DYNAMIC_CONFIG.blocking_write());
            drop(turn);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fields set go back, the first value of one set twice; one changed
    /// meanwhile and not set through the turn keeps its change. A turn
    /// dropped without `put_back` puts back as well, before the next turn:
    /// also while a reader holds the settings.
    #[tokio::test]
    async fn a_turn_puts_back_its_own_fields_and_no_other() {
        let mut turn = SettingsTurn::take().await;
        let (base, bypass, merope) = {
            let config = GLOBAL_DYNAMIC_CONFIG.read().await;
            (
                config.github_api_base_url.clone(),
                config.proxy_bypass.clone(),
                config.merope_enabled,
            )
        };
        let base_field: fn(&mut DynamicConfig) -> &mut Option<String> =
            |config| &mut config.github_api_base_url;
        turn.set(base_field, Some("https://first.invalid".into()))
            .await;
        turn.set(base_field, Some("https://second.invalid".into()))
            .await;
        turn.set(|config| &mut config.merope_enabled, !merope).await;
        let put_back = {
            let mut config = GLOBAL_DYNAMIC_CONFIG.write().await;
            config.proxy_bypass = Some("meanwhile.invalid".into());
            // What `put_back` does, the turn still held.
            SettingsTurn::undo(&mut turn.put_back, &mut config);
            let seen = (
                config.github_api_base_url.clone(),
                config.proxy_bypass.clone(),
                config.merope_enabled,
            );
            config.proxy_bypass = bypass;
            seen
        };
        turn.set(base_field, Some("https://dropped.invalid".into()))
            .await;
        drop(turn);
        let dropped = {
            let _next = SettingsTurn::take().await;
            GLOBAL_DYNAMIC_CONFIG
                .read()
                .await
                .github_api_base_url
                .clone()
        };
        // Dropped while a reader holds the settings: put back by the thread,
        // before the next turn.
        let mut turn = SettingsTurn::take().await;
        turn.set(base_field, Some("https://read.invalid".into()))
            .await;
        let reading = GLOBAL_DYNAMIC_CONFIG.read().await;
        drop(turn);
        // The thread cannot put back while this reads: the turn is still its.
        let let_go_early = DYNAMIC_CONFIG_TURN.try_lock().is_ok();
        drop(reading);
        let dropped_while_read = {
            let _next = SettingsTurn::take().await;
            GLOBAL_DYNAMIC_CONFIG
                .read()
                .await
                .github_api_base_url
                .clone()
        };
        assert_eq!(
            put_back,
            (base.clone(), Some("meanwhile.invalid".into()), merope)
        );
        assert_eq!(dropped, base);
        assert!(
            !let_go_early,
            "the turn is let go before the fields are back"
        );
        assert_eq!(dropped_while_read, base);
    }
}
