//! Work shown to the user as `$/progress` (`window/workDoneProgress`), as
//! jdtls shows its startup ("Starting", "Importing Maven project(s)").
//! A client that does not show it is sent nothing.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use std::future::Future;

use tower_lsp::Client;

use crate::util::Tally;
use tower_lsp::lsp_types::notification::Progress as ProgressNotification;
use tower_lsp::lsp_types::request::WorkDoneProgressCreate;
use tower_lsp::lsp_types::{
    NumberOrString, ProgressParams, ProgressParamsValue, WorkDoneProgress, WorkDoneProgressBegin,
    WorkDoneProgressCreateParams, WorkDoneProgressEnd, WorkDoneProgressReport,
};

/// How long a client has to accept the token: one that never answers must
/// not hold the work it is told of.
const CREATE_WAIT: Duration = Duration::from_secs(5);

/// How often counted work is reported: often enough to move, rarely
/// enough not to flood the client.
const TRACK_EVERY: Duration = Duration::from_millis(250);

/// One progress the client shows, from [`Progress::begin`] to
/// [`Progress::end`]. Without a token (the client shows none, or refused
/// it) every call does nothing.
pub struct Progress {
    client: Client,
    token: Option<NumberOrString>,
}

impl Progress {
    pub async fn begin(
        client: &Client,
        enabled: bool,
        title: &str,
        message: &str,
        percentage: Option<u32>,
    ) -> Progress {
        let mut progress = Progress {
            client: client.clone(),
            token: None,
        };
        if !enabled {
            return progress;
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let token = NumberOrString::String(format!(
            "javak-lsp/{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let created = tokio::time::timeout(
            CREATE_WAIT,
            client.send_request::<WorkDoneProgressCreate>(WorkDoneProgressCreateParams {
                token: token.clone(),
            }),
        )
        .await;
        if !matches!(created, Ok(Ok(()))) {
            return progress;
        }
        progress
            .send(
                WorkDoneProgress::Begin(WorkDoneProgressBegin {
                    title: title.to_owned(),
                    cancellable: Some(false),
                    message: Some(message.to_owned()),
                    percentage,
                }),
                &token,
            )
            .await;
        progress.token = Some(token);
        progress
    }

    /// Say what runs now, and how far the work is (`0..=100`) when that
    /// is known; without it the client keeps the last it showed.
    pub async fn report(&self, percentage: Option<u32>, message: &str) {
        let Some(token) = self.token.as_ref() else {
            return;
        };
        let report = WorkDoneProgress::Report(WorkDoneProgressReport {
            cancellable: Some(false),
            message: Some(message.to_owned()),
            percentage: percentage.map(|percentage| percentage.min(100)),
        });
        self.send(report, token).await;
    }

    /// Wait for `work`, which counts in `tally`, telling the client how
    /// far it is — `label (done/total)`, and the share done — as it goes.
    pub async fn track<T>(&self, label: &str, tally: &Tally, work: impl Future<Output = T>) -> T {
        if self.token.is_none() {
            return work.await;
        }
        tokio::pin!(work);
        let mut tick = tokio::time::interval(TRACK_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last = (0, 0);
        loop {
            tokio::select! {
                output = &mut work => return output,
                _ = tick.tick() => {
                    let (done, total) = tally.get();
                    if total > 0 && (done, total) != last {
                        last = (done, total);
                        let share = (done * 100 / total) as u32;
                        self.report(Some(share), &format!("{label} ({done}/{total})")).await;
                    }
                }
            }
        }
    }

    pub async fn end(self, message: Option<&str>) {
        let Some(token) = self.token.clone() else {
            return;
        };
        let end = WorkDoneProgress::End(WorkDoneProgressEnd {
            message: message.map(str::to_owned),
        });
        self.send(end, &token).await;
    }

    async fn send(&self, value: WorkDoneProgress, token: &NumberOrString) {
        self.client
            .send_notification::<ProgressNotification>(ProgressParams {
                token: token.clone(),
                value: ProgressParamsValue::WorkDone(value),
            })
            .await;
    }
}
