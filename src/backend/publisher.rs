//! Tells the client the diagnostics of the open files, beside the
//! requests: an open or an edit does not wait for them, so neither does
//! the completion or the definition asked right after it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tower_lsp::Client;
use tower_lsp::lsp_types::Url;

use super::diagnostics::diagnostics;
use crate::indexer::Indexer;

/// How long a file is left alone before it is analysed. An editor asks for
/// the completion right after the edit: it is answered first, without the
/// memory of an analysis beside its own. And while someone types, the texts
/// in between are not analysed at all.
const QUIET: Duration = Duration::from_millis(100);

pub(super) struct Publisher {
    indexer: Arc<Indexer>,
    client: Client,
    /// Whether the client reads a diagnostic's `unnecessary` tag.
    tags: Arc<AtomicBool>,
    asked: Asked,
    /// Held while one file is analysed and told: one at a time, so that the
    /// memory of an analysis is taken once and the answers go out in order.
    turn: tokio::sync::Mutex<()>,
}

impl Publisher {
    pub(super) fn new(indexer: Arc<Indexer>, client: Client, tags: Arc<AtomicBool>) -> Self {
        Self {
            indexer,
            client,
            tags,
            asked: Asked::default(),
            turn: tokio::sync::Mutex::default(),
        }
    }

    /// Tells the client what there is to say of `uri` as it is now. Returns
    /// at once. Of several calls for one file, only the last is sure to be
    /// answered: what an earlier one finds is of a text that is gone.
    pub(super) fn publish(self: &Arc<Self>, uri: Url) {
        let ask = self.asked.next(&uri);
        let this = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(QUIET).await;
            let _turn = this.turn.lock().await;
            if !this.asked.is_last(&uri, ask) {
                return;
            }
            let analysis = {
                let (this, uri) = (Arc::clone(&this), uri.clone());
                tokio::task::spawn_blocking(move || {
                    diagnostics(&this.indexer, this.tags.load(Ordering::Relaxed), &uri)
                })
            };
            match analysis.await {
                Ok(found) if this.asked.is_last(&uri, ask) => {
                    this.client.publish_diagnostics(uri, found, None).await;
                }
                Ok(_) => {}
                Err(error) => log::error!("diagnostics of {uri}: {error}"),
            }
        });
    }

    /// The file was closed: nothing asked of it before is told any more.
    pub(super) fn forget(&self, uri: &Url) {
        self.asked.forget(uri);
    }
}

/// The last ask for each open file.
#[derive(Default)]
struct Asked(Mutex<(u64, HashMap<Url, u64>)>);

impl Asked {
    /// Numbers a new ask for `uri`. The numbers are not used again, not
    /// even for a file closed and opened again.
    fn next(&self, uri: &Url) -> u64 {
        let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        asked.0 += 1;
        let ask = asked.0;
        asked.1.insert(uri.clone(), ask);
        ask
    }

    fn is_last(&self, uri: &Url, ask: u64) -> bool {
        let asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        asked.1.get(uri) == Some(&ask)
    }

    fn forget(&self, uri: &Url) {
        let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        asked.1.remove(uri);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Url {
        Url::parse(&format!("file:///{name}.java")).expect("a URL")
    }

    #[test]
    fn an_edit_replaces_the_ask_before_it_for_its_file_only() {
        let asked = Asked::default();
        let opened = asked.next(&file("A"));
        let other = asked.next(&file("B"));
        let edited = asked.next(&file("A"));
        assert!(!asked.is_last(&file("A"), opened));
        assert!(asked.is_last(&file("A"), edited));
        assert!(asked.is_last(&file("B"), other));
    }

    #[test]
    fn a_file_closed_and_opened_again_does_not_get_the_old_answer() {
        let asked = Asked::default();
        let before = asked.next(&file("A"));
        asked.forget(&file("A"));
        assert!(!asked.is_last(&file("A"), before));
        let after = asked.next(&file("A"));
        assert!(!asked.is_last(&file("A"), before));
        assert!(asked.is_last(&file("A"), after));
    }
}
