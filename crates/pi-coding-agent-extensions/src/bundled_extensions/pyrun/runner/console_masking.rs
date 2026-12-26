//! Masks secrets in console updates before they are saved, cut or shown.
//!
//! Pyrun sends each printed piece as its own update, so a secret such as a private key can have
//! parts in several updates.

use super::*;
use crate::utils::secret_filter::SecretFilter;

/// More text than any secret has; it is released even if its end can still be a part of one.
const MAX_HELD_UNITS: usize = 64 * 1024;

pub(super) struct ConsoleMasker {
    secrets: SecretFilter,
    report: PyrunProgressCallback,
    held: Mutex<Vec<CanonicalPyrunProgressUpdate>>,
}

impl ConsoleMasker {
    pub(super) fn new(secrets: SecretFilter, report: PyrunProgressCallback) -> Self {
        Self {
            secrets,
            report,
            held: Mutex::default(),
        }
    }

    /// Reports the update, or holds it back while its text can end within a secret.
    pub(super) fn report(&self, update: CanonicalPyrunProgressUpdate) -> Result<(), PyrunRunnerError> {
        if update.message_type() != "console" || update.text().is_none() {
            self.finish()?;
            return (self.report)(update);
        }
        let mut held = self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        held.push(update);
        let text = JsString::join(held.iter().filter_map(CanonicalPyrunProgressUpdate::text), "");
        if text.len() < MAX_HELD_UNITS && self.secrets.can_continue(&text) {
            return Ok(());
        }
        self.release(std::mem::take(&mut held))
    }

    /// Reports the updates held back when no more text follows.
    pub(super) fn finish(&self) -> Result<(), PyrunRunnerError> {
        let mut held = self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.release(std::mem::take(&mut held))
    }

    fn release(&self, updates: Vec<CanonicalPyrunProgressUpdate>) -> Result<(), PyrunRunnerError> {
        let texts: Vec<JsString> = updates.iter().filter_map(|update| update.text().cloned()).collect();
        updates
            .iter()
            .zip(self.secrets.mask_parts(&texts, ""))
            .try_for_each(|(update, text)| (self.report)(update.with_text(text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY5zA7aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY";

    fn reported(pieces: &[&str], finish: bool) -> Vec<String> {
        let reported = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&reported);
        let masker = ConsoleMasker::new(
            SecretFilter::from_host(),
            Arc::new(move |update| {
                let text = update.text().map(JsString::to_utf8_lossy).unwrap_or_default();
                sink.lock().unwrap().push(text);
                Ok(())
            }),
        );
        for piece in pieces {
            let raw = pi_js_compat::js_json!({"type": "console", "stream": "stdout", "text": *piece});
            masker.report(CanonicalPyrunProgressUpdate { raw }).unwrap();
        }
        if finish {
            masker.finish().unwrap();
        }
        let reported = reported.lock().unwrap();
        reported.clone()
    }

    #[test]
    fn masks_a_private_key_with_one_update_for_each_line() {
        let line = format!("{LINE}\n");
        let mut pieces = vec!["before\n", "-----BEGIN PRIVATE KEY-----\n"];
        pieces.extend(std::iter::repeat_n(line.as_str(), 28));
        pieces.extend(["-----END PRIVATE KEY-----\n", "after\n"]);
        let texts = reported(&pieces, true);
        assert_eq!(texts.len(), pieces.len());
        let output = texts.concat();
        assert!(!output.contains(&LINE[..8]), "{output}");
        assert_eq!(output.len(), pieces.concat().len());
        assert!(output.starts_with("before\n-----BEGIN PRIVATE KEY-----[secret:PRIVATE_KEY]"));
        assert!(output.ends_with("-----END PRIVATE KEY-----\nafter\n"));
    }

    #[test]
    fn reports_ordinary_text_at_once_and_a_possible_start_at_the_end() {
        assert_eq!(reported(&["1/3", " 2/3"], false), ["1/3", " 2/3"]);
        assert_eq!(reported(&["name: ", "key="], false), ["name: "]);
        assert_eq!(reported(&["name: ", "key="], true), ["name: ", "key="]);
    }
}
