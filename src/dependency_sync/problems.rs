//! What a dependency sync could not resolve. Like IntelliJ's Maven and
//! Gradle import, the sync keeps every library that did resolve (they are
//! indexed) and tells the person about the rest, instead of failing whole.

use serde::{Deserialize, Serialize};

/// How many unresolved coordinates the message names before "and N more".
const NAMED: usize = 5;

/// The dependencies a sync left out, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SyncProblems {
    /// `group:artifact:version` of each declared dependency that could not
    /// be resolved (not found, repository unreachable), in build order.
    #[serde(default)]
    pub(crate) unresolved: Vec<String>,
    /// The build tool's own short explanation, when it gave one: Maven's
    /// failure summary, or the reason Gradle gave for the first unresolved
    /// dependency.
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

impl SyncProblems {
    pub(crate) fn is_empty(&self) -> bool {
        self.unresolved.is_empty() && self.reason.is_none()
    }

    /// Adds `coordinate` once, keeping the first reason given.
    pub(crate) fn add(&mut self, coordinate: String, reason: Option<String>) {
        if !self.unresolved.contains(&coordinate) {
            self.unresolved.push(coordinate);
        }
        if self.reason.is_none() {
            self.reason = reason.filter(|reason| !reason.is_empty());
        }
    }

    /// The notification for the client: the unresolved dependencies by
    /// name, that the rest is indexed, and the build tool's reason. `None`
    /// when nothing went wrong.
    pub(crate) fn message(&self, build_tool: &str) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let build_tool = match build_tool {
            "gradle" => "Gradle",
            "maven" => "Maven",
            other => other,
        };
        let mut message = match self.unresolved.len() {
            0 => format!(
                "javak-lsp: {build_tool} could not resolve the dependencies of some modules; \
                 the libraries it resolved are indexed."
            ),
            count => {
                let mut names = self.unresolved[..count.min(NAMED)].join(", ");
                if count > NAMED {
                    names.push_str(&format!(" and {} more", count - NAMED));
                }
                let noun = if count == 1 {
                    "dependency"
                } else {
                    "dependencies"
                };
                format!(
                    "javak-lsp: {build_tool} could not resolve {count} {noun}: {names}. \
                     The other libraries are indexed."
                )
            }
        };
        if let Some(reason) = &self.reason {
            message.push('\n');
            message.push_str(reason);
        }
        Some(message)
    }
}
