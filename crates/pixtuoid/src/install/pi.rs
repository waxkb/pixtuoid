//! pi bridge install target — a TS EXTENSION, not a config block.
//!
//! pi has no config-level shell hook (its hooks are in-process TS extension
//! modules), so pixtuoid drops an extension at
//! `<pi-agent-dir>/extensions/pixtuoid.ts`, which pi auto-discovers at
//! startup (`packages/coding-agent/src/core/extensions/loader.ts:886-935` at
//! `v1.11.0`). The extension forwards the lifecycle allowlist into the
//! `pixtuoid-hook` shim; the shim's absolute path is baked in (JSON-escaped)
//! at install time from the `pi_extension.ts` template.
//!
//! The extension FILE is the target's owned primary, so install renders the
//! whole file and a disconnect replaces it with a sentinel-free no-op stub.
//! ACCEPTED residual: uninstall leaves that stub rather than deleting the file
//! — the orchestrator's `write_atomic` can't delete, and the stub is a harmless
//! empty module.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::install::merge::SentinelPlugin;

/// Marks the extension as holding pixtuoid's hooks (`holds_hooks`); the removed stub
/// lacks it, so a re-disconnect is a no-op.
const SENTINEL: &str = "@pixtuoid-pi-extension";

pub(crate) const EXTENSION_TEMPLATE: &str = include_str!("pi_extension.ts");

/// A valid empty ES module WITHOUT the sentinel, so a re-uninstall is a no-op.
pub(crate) const REMOVED_STUB: &str = "// pixtuoid pi extension removed by disconnecting pi in pixtuoid's Sources panel (press s).\nexport default function () {}\n";

const EXTENSION: SentinelPlugin = SentinelPlugin {
    sentinel: SENTINEL,
    what: "the pi extension",
};

/// The extensions root is core's [`pi_extensions_dir`], never a second copy of
/// that resolver (#880). Accepted residual: project-local `.pi/extensions` sits
/// in a project's own tree, so pixtuoid installs the global route only.
///
/// [`pi_extensions_dir`]: pixtuoid_core::source::pi::pi_extensions_dir
pub(crate) fn default_config_path() -> Result<PathBuf> {
    let dir = pixtuoid_core::source::pi::pi_extensions_dir().ok_or_else(|| {
        crate::install::io::home_unset("the home pi needs", pixtuoid_core::platform::USER_HOME_VAR)
    })?;
    Ok(dir.join("pixtuoid.ts"))
}

/// Presence probe for auto-detect: probe pi's OWN agent dir, NOT our extension
/// file — keying on our own artifact would chicken-and-egg (pi could never be
/// auto-detected until AFTER we'd installed into it).
pub(crate) fn detect_installed() -> bool {
    pixtuoid_core::source::pi::pi_agent_dir().is_some_and(|dir| dir.exists())
}

/// The extension spawns the shim by embedded path (no PATH reliance), so
/// `_explicit` — Claude's bare-vs-absolute switch — is irrelevant here: pi
/// always needs the absolute path.
pub(crate) fn hook_command(resolved: &Path, _explicit: bool) -> Result<String> {
    crate::install::merge::hook_path_str(resolved).map(str::to_string)
}

pub(crate) fn holds_hooks(content: &str) -> Result<bool> {
    Ok(EXTENSION.holds_hooks(content))
}

pub(crate) fn verify_schema(content: &str) -> crate::install::verify::SchemaParse {
    use crate::install::verify::{baked_shim, sentinel_plugin_schema};
    sentinel_plugin_schema(&EXTENSION, content, baked_shim(content))
}

pub(crate) fn render_extension(hook_path: &str) -> Result<String> {
    crate::install::merge::bake_hook_path(EXTENSION_TEMPLATE, hook_path, "pi")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::merge::HOOK_PLACEHOLDER;

    #[test]
    fn the_presence_probe_reads_pis_agent_dir() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("agent");
        temp_env::with_vars(
            [
                ("PI_CODING_AGENT_DIR", Some(dir.as_path())),
                ("HOME", Some(home.path())),
                ("USERPROFILE", Some(home.path())),
            ],
            || {
                let probe = crate::install::target::PI.presence_probe;
                assert!(!probe());
                std::fs::create_dir(&dir).unwrap();
                assert!(probe());
            },
        );
    }

    /// The bridge must never hold a gate: pi's `tool_call` handlers fail
    /// CLOSED (a throw blocks the user's tool), so the extension may only ever
    /// observe, and its selftest holds what it registers to
    /// `DECODED_HOOK_EVENTS`.
    #[test]
    fn the_extension_registers_no_gating_handlers_and_does_not_block_on_anything_else() {
        // The one blocking call is the shim, bounded by its own
        // `transport::WRITE_TIMEOUT_MS` watchdog.
        assert_eq!(
            EXTENSION_TEMPLATE.matches("spawnSync(").count(),
            1,
            "exactly one spawn point — the bounded shim"
        );
        for gate in ["tool_call", "tool_result", "input", "session_before"] {
            assert!(
                !pixtuoid_core::source::pi::DECODED_HOOK_EVENTS
                    .iter()
                    .any(|e| e.starts_with(gate)),
                "`{gate}*` is a blocking/gating handler class — the bridge is \
                 observe-only"
            );
        }
    }

    #[test]
    fn verify_schema_reports_the_baked_shim_and_every_way_the_bridge_can_be_dead() {
        use crate::install::verify::ShimRef;

        let installed = render_extension("/opt/bin/pixtuoid-hook").unwrap();
        let sound = verify_schema(&installed);
        assert!(
            sound.issues.is_empty(),
            "a freshly rendered extension is sound — got {:?}",
            sound.issues
        );
        assert_eq!(
            sound.shim,
            ShimRef::Absolute(std::path::PathBuf::from("/opt/bin/pixtuoid-hook")),
            "the baked HOOK_PATH must be reported, or the shim-on-disk check is skipped"
        );

        let unsubstituted = format!("// {SENTINEL}\nconst HOOK_PATH = {HOOK_PLACEHOLDER};\n");
        assert!(
            verify_schema(&unsubstituted)
                .issues
                .iter()
                .any(|i| i.contains("placeholder")),
            "an unsubstituted placeholder must be reported"
        );

        let no_binding = format!("// {SENTINEL}\nexport default function () {{}}\n");
        assert!(
            verify_schema(&no_binding)
                .issues
                .iter()
                .any(|i| i.contains("HOOK_PATH")),
            "an unreadable HOOK_PATH must be reported, not silently accepted"
        );
    }

    #[test]
    fn install_bakes_the_hook_path_and_carries_the_sentinel() {
        let out = render_extension("/opt/bin/pixtuoid-hook").unwrap();
        assert!(out.contains(SENTINEL));
        assert!(out.contains("\"/opt/bin/pixtuoid-hook\""));
        assert!(!out.contains(HOOK_PLACEHOLDER));
        assert!(out.contains("--source"), "spawns the shim with --source pi");
    }

    #[test]
    fn a_path_with_special_chars_bakes_as_a_valid_escaped_literal() {
        let out = render_extension(r#"/weird/pi"x\hook"#).unwrap();
        assert!(out.contains(r#""/weird/pi\"x\\hook""#));
    }

    #[test]
    fn only_the_installed_extension_holds_hooks_and_the_stub_is_inert() {
        assert!(holds_hooks(&render_extension("/opt/bin/pixtuoid-hook").unwrap()).unwrap());
        let removed = crate::install::target::PI.removed();
        assert!(
            removed.contains("export default function () {}"),
            "stub is a valid inert module — pi still imports and calls it"
        );
        let foreign = "export default function (pi) {}\n";
        for content in [foreign, &removed] {
            assert!(!holds_hooks(content).unwrap(), "{content}");
        }
    }

    /// The one string deciding whether pi ever LOADS what install writes.
    #[test]
    fn default_path_is_the_extension_under_the_agent_dirs_extensions() {
        let home = tempfile::tempdir().unwrap();
        let vars = [
            ("PI_CODING_AGENT_DIR", None),
            ("PI_CODING_AGENT_SESSION_DIR", None),
            ("HOME", Some(home.path().as_os_str())),
            ("USERPROFILE", Some(home.path().as_os_str())),
        ];
        let p = temp_env::with_vars(vars, default_config_path).expect("a home resolves");
        let agent = home.path().join(".pi").join("agent");
        assert_eq!(p, agent.join("extensions").join("pixtuoid.ts"));
    }

    #[test]
    fn hook_command_returns_the_absolute_path() {
        assert_eq!(
            hook_command(Path::new("/opt/bin/pixtuoid-hook"), false).unwrap(),
            "/opt/bin/pixtuoid-hook"
        );
    }
}
