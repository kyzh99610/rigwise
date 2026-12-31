//! Live progress messages sent to the window while long jobs run.

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::util::log;

#[derive(Serialize, Clone, Debug)]
pub struct Progress {
    pub task: String,
    pub item: String,
    pub stage: String,
    pub message: String,
    pub percent: Option<f64>,
}

#[derive(Clone)]
pub struct Reporter {
    app: Option<AppHandle>,
    task: String,
}

impl Reporter {
    pub fn new(app: &AppHandle, task: &str) -> Self {
        Reporter { app: Some(app.clone()), task: task.into() }
    }

    /// A reporter that only writes to the log (tests, and `--install-pawnio` from the installer).
    pub fn silent(task: &str) -> Self {
        Reporter { app: None, task: task.into() }
    }

    /// Nobody sees what it says.
    pub fn is_silent(&self) -> bool {
        self.app.is_none()
    }

    pub fn send(&self, item: &str, stage: &str, message: &str) {
        log(&tr!("[{task}] {item} · {stage}：{message}", task = self.task, item, stage, message));
        self.emit(item, stage, message, None);
    }

    /// Progress percentage updates are not logged (too many lines).
    pub fn percent(&self, item: &str, stage: &str, message: &str, pct: f64) {
        self.emit(item, stage, message, Some(pct));
    }

    /// Unlogged update with an optional percentage.
    pub fn progress(&self, item: &str, stage: &str, message: &str, pct: Option<f64>) {
        self.emit(item, stage, message, pct);
    }

    fn emit(&self, item: &str, stage: &str, message: &str, percent: Option<f64>) {
        if let Some(app) = &self.app {
            let _ = app.emit(
                "progress",
                Progress {
                    task: self.task.clone(),
                    item: item.into(),
                    stage: stage.into(),
                    message: message.into(),
                    percent,
                },
            );
        }
    }
}
