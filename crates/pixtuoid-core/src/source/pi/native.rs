//! The `native`-only runtime half of the pi source: the transcript watcher over
//! pi's sessions root.

use std::path::PathBuf;

use anyhow::{Context as _, Result};

use super::{SOURCE_NAME, pi_sessions_dir};
use crate::source::Source;
use crate::source::TaggedSender;
use crate::source::jsonl::JsonlWatcher;
use crate::source::registry::{Native, NativeTranscript};

/// Source that watches pi's sessions directory recursively.
#[derive(Debug)]
pub struct PiSource {
    /// The watched pi `sessions` root (or the custom session directory).
    pub sessions_root: PathBuf,
}

impl PiSource {
    /// Construct pointed at the default pi sessions root, if pi's home resolves.
    pub fn default_paths() -> Option<Self> {
        Some(Self {
            sessions_root: pi_sessions_dir()?,
        })
    }

    /// A source over one root — the test/replay shape.
    #[doc(hidden)]
    pub fn single_root(sessions_root: PathBuf) -> Self {
        Self { sessions_root }
    }
}

impl Source for PiSource {
    fn name(&self) -> &str {
        SOURCE_NAME
    }

    async fn run(self: Box<Self>, tx: TaggedSender) -> Result<()> {
        let watcher = JsonlWatcher::new(self.sessions_root, SOURCE_NAME.to_string())
            .context("no transcript row")?;
        watcher.run(tx).await
    }
}

pub(crate) const TRANSCRIPT: NativeTranscript = NativeTranscript {
    activity_recency: None,
    head_label: None,
    derive_label: None,
    cwd_derive: None,
};

/// No focus probe: a session the bridge stamped uses `HookPidWatch`; one it
/// never did (a run before the extension was installed) has no first-party pid
/// source — pi writes no live-session registry and holds no fd on the file.
pub(crate) const NATIVE: Native = Native {
    root: Some(sessions_root),
    focus_probe: None,
};

fn sessions_root() -> Option<PathBuf> {
    pi_sessions_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_paths_points_at_the_agent_sessions_dir() {
        let home = tempfile::tempdir().unwrap();
        let vars = [
            ("PI_CODING_AGENT_DIR", None),
            ("PI_CODING_AGENT_SESSION_DIR", None),
            ("HOME", Some(home.path().as_os_str())),
            ("USERPROFILE", Some(home.path().as_os_str())),
        ];
        temp_env::with_vars(vars, || {
            assert_eq!(
                PiSource::default_paths().map(|s| s.sessions_root),
                Some(home.path().join(".pi").join("agent").join("sessions"))
            );
        });
    }

    #[test]
    fn a_single_root_names_itself() {
        let src = PiSource::single_root(PathBuf::from("/tmp/pi-sessions"));
        assert_eq!(src.name(), SOURCE_NAME);
    }
}
