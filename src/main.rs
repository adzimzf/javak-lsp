use std::sync::Arc;

use javak_lsp::{backend::service::service, indexer::Indexer};
use tower_lsp::Server;

#[tokio::main]
async fn main() {
    let indexer = Arc::new(Indexer::new());
    let (service, socket) = service(indexer);
    // Library searches wait their turn without taking the place of the
    // quick requests behind them: a request past the limit is not read
    // until one is answered, and an editor sends a code lens resolve (a
    // search) for every method of a file at each edit, hundreds at once.
    // 64 were all lenses, and the completion behind them waited seconds.
    // A waiting request costs a few hundred bytes.
    Server::new(tokio::io::stdin(), tokio::io::stdout(), socket)
        .concurrency_level(4096)
        .serve(service)
        .await;
}
