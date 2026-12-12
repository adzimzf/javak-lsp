//! The server as a service: tower-lsp's, with the capabilities added to
//! the `initialize` answer that lsp-types 0.94 has no field for (type
//! hierarchy, LSP 3.17), though tower-lsp routes their requests.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use serde_json::Value;
use tower_lsp::jsonrpc::{Error, Request, Response};
use tower_lsp::{ClientSocket, ExitedError, LspService};
use tower_service::Service;

use super::completion_list::{Lists, list_id, shape};
use super::{Backend, backend_over};
use crate::indexer::Indexer;

/// The capabilities `initialize` adds to what tower-lsp writes.
const ADDED_CAPABILITIES: &[&str] = &["typeHierarchyProvider"];

/// The service and its socket, over `indexer`.
pub fn service(indexer: Arc<Indexer>) -> (Advertised, ClientSocket) {
    let (inner, socket) = LspService::new(move |client| backend_over(indexer, client));
    let lists = inner.inner().completion_lists();
    (Advertised { inner, lists }, socket)
}

/// tower-lsp's service, its `initialize` answer naming what was added and
/// its Java completion lists written as jdtls writes them.
pub struct Advertised {
    inner: LspService<Backend>,
    /// The backend's completion lists, whose defaults a list is shaped with.
    lists: Arc<Lists>,
}

/// A completion answer shaped with its list's defaults
/// ([`super::completion_list::shape`]), where it is a list the backend
/// numbered.
fn shaped(response: Response, lists: &Lists) -> Response {
    let (id, body) = response.into_parts();
    let body = body.map(
        |result| match list_id(&result).and_then(|rid| lists.defaults(rid)) {
            Some(defaults) => shape(result, defaults),
            None => result,
        },
    );
    Response::from_parts(id, body)
}

impl Service<Request> for Advertised {
    type Response = Option<Response>;
    type Error = ExitedError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let initializing = request.method() == "initialize";
        let completing = request.method() == "textDocument/completion";
        let id = request.id().cloned();
        let note = trace::describe(&request);
        let answer = self.inner.call(request);
        let lists = completing.then(|| Arc::clone(&self.lists));
        let work = async move {
            // tower-lsp polls every handler in one task, so the work of one
            // holds up reading the next message and every other handler
            // until it is done. A request runs as a task of its own, where
            // the others can go on beside it (and a handler that panics
            // answers with an error rather than never). The task starts
            // when this future is first polled, which is in the order the
            // messages came in: an edit is in place before the request
            // that follows it reads. A notification stays here, in order.
            let response = match id {
                Some(id) => match tokio::spawn(answer).await {
                    Ok(answered) => answered?,
                    Err(_) => Some(Response::from_error(id, Error::internal_error())),
                },
                None => answer.await?,
            };
            if let Some(lists) = lists {
                return Ok(response.map(|response| shaped(response, &lists)));
            }
            if !initializing {
                return Ok(response);
            }
            Ok(response.map(|response| {
                let (id, body) = response.into_parts();
                let body = body.map(|mut result| {
                    if let Some(capabilities) = result
                        .get_mut("capabilities")
                        .and_then(Value::as_object_mut)
                    {
                        for added in ADDED_CAPABILITIES {
                            capabilities.insert((*added).to_owned(), Value::Bool(true));
                        }
                    }
                    result
                });
                Response::from_parts(id, body)
            }))
        };
        match note {
            None => Box::pin(work),
            Some(note) => Box::pin(async move {
                let started = std::time::Instant::now();
                let out = work.await;
                trace::finish(&note, started, &out);
                out
            }),
        }
    }
}

/// What the server was asked and how it answered, one line each, in the
/// file `JAVAK_LSP_TRACE` names: for finding what an editor sends and what
/// it gets back when the server seems not to answer. Off unless it is set.
mod trace {
    use std::io::Write;
    use std::sync::OnceLock;
    use std::time::Instant;

    use tower_lsp::ExitedError;
    use tower_lsp::jsonrpc::{Request, Response};

    fn file() -> Option<&'static std::sync::Mutex<std::fs::File>> {
        static FILE: OnceLock<Option<std::sync::Mutex<std::fs::File>>> = OnceLock::new();
        FILE.get_or_init(|| {
            let path = std::env::var_os("JAVAK_LSP_TRACE")?;
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()?;
            Some(std::sync::Mutex::new(file))
        })
        .as_ref()
    }

    fn now() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis())
    }

    fn write(line: &str) {
        if let Some(file) = file()
            && let Ok(mut file) = file.lock()
        {
            let _ = writeln!(file, "{line}");
        }
    }

    /// The request's method, where it is in its file, and when it came.
    pub fn describe(request: &Request) -> Option<String> {
        file()?;
        let params = request.params();
        let at = params
            .and_then(|params| params.get("position"))
            .map(|position| format!(" at {position}"))
            .unwrap_or_default();
        let edit = params
            .and_then(|params| params.get("contentChanges"))
            .and_then(|changes| changes.get(0))
            .and_then(|change| change.get("text"))
            .and_then(|text| text.as_str())
            .map(|text| format!(" text {} bytes", text.len()))
            .unwrap_or_default();
        let note = format!(
            "{} {}{at}{edit}",
            request.method(),
            request.id().map_or(String::new(), |id| format!("#{id}"))
        );
        write(&format!("{} > {note}", now()));
        Some(note)
    }

    /// How long the answer took and what it held.
    pub fn finish(note: &str, started: Instant, out: &Result<Option<Response>, ExitedError>) {
        let held = match out {
            Ok(Some(response)) => match serde_json::to_value(response) {
                Ok(value) => match value.get("result") {
                    Some(result) if result.is_null() => "null".to_owned(),
                    Some(result) => match result.get("items").unwrap_or(result) {
                        serde_json::Value::Array(items) => format!("{} items", items.len()),
                        _ => "object".to_owned(),
                    },
                    None => format!(
                        "error {}",
                        value
                            .get("error")
                            .map_or(String::new(), ToString::to_string)
                    ),
                },
                Err(_) => "unreadable".to_owned(),
            },
            Ok(None) => "no answer".to_owned(),
            Err(_) => "service exited".to_owned(),
        };
        write(&format!(
            "{} < {note} {}ms: {held}",
            now(),
            started.elapsed().as_millis()
        ));
    }
}
