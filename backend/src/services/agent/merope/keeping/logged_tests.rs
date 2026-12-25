//! What is logged as a talk is gone over, held to: how it went, and never a
//! word of what anyone said.

use std::io::Write;
use std::sync::{Arc, Mutex};

use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::SubscriberExt;

/// What this thread logs of ours while it lives, down to the least (a test's
/// runtime is its own thread; what others log, a statement by its driver, is
/// not looked at).
pub(in crate::services::agent::merope) struct Logged {
    lines: Lines,
    _here: tracing::subscriber::DefaultGuard,
}

#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logged {
    pub(in crate::services::agent::merope) fn start() -> Self {
        let lines = Lines::default();
        let to = lines.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || to.clone())
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .finish()
            .with(filter_fn(|meta| meta.target().starts_with("myriad")));
        Self {
            lines,
            _here: tracing::subscriber::set_default(subscriber),
        }
    }

    /// What was logged; red where any of `words` is in it, written out or
    /// escaped.
    pub(in crate::services::agent::merope) fn without(self, words: &[&str]) -> String {
        let text = String::from_utf8(self.lines.0.lock().unwrap().clone()).unwrap();
        for word in words {
            assert!(!text.contains(word), "{word} is in the log: {text}");
            let in_json: String =
                (word.encode_utf16().map(|one| format!("\\u{one:04x}"))).collect();
            for escaped in [word.escape_unicode().to_string(), in_json] {
                assert!(!text.contains(&escaped), "{word} is in the log: {text}");
            }
        }
        text
    }
}

#[test]
#[should_panic(expected = "is in the log")]
fn a_word_of_theirs_in_the_log_is_seen() {
    let logged = Logged::start();
    tracing::warn!(error = "我家的猫今天满三岁了", "not kept");
    logged.without(&["我家的猫"]);
}
