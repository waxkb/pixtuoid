//! Pi coding agent (`pi`, <https://github.com/earendil-works/pi>) source.
//! HYBRID: the durable authority is the session transcript
//! (`<agent-dir>/sessions/<encoded-cwd>/<ts>_<id>.jsonl`, or the custom
//! session directory the env/setting names), read by one `JsonlWatcher`.
//! Pi has no config-level shell hook seam — its hooks are in-process TS
//! extension modules — so the hook plane is a pixtuoid-owned bridge extension
//! (`pixtuoid/src/install/pi_extension.ts`, auto-discovered from the agent
//! dir's `extensions/`) whose payloads `decode_pi_hook_payload` claims. It
//! forwards what the transcript can never carry: pre-persist presence, the
//! run's turn brackets, and the clean exit (pi writes no end record into the
//! transcript) with the process's own `_pid`. Both transports key on the transcript file's stem
//! ([`pi_id_from_path`]), so they mint ONE AgentId per session; with the bridge
//! missing the transcript alone carries the session.
//!
//! Cites are `earendil-works/pi` at `v1.11.0`, `src/` its
//! `packages/coding-agent/src/`: `config.ts`, `main.ts`,
//! `core/session-manager.ts`, `core/extensions/loader.ts`,
//! `core/extensions/types.ts`, `core/agent-session-runtime.ts`,
//! `modes/print-mode.ts`, `modes/interactive/interactive-mode.ts`.

use std::path::{Path, PathBuf};

use crate::source::decoder::DecodeResult as Result;
use serde_json::Value;

use crate::AgentId;
use crate::source::decoder::Hook;
use crate::source::decoder::{
    HeadVerdict, MAX_DECODED_FIELD_CHARS, ellipsize, every_path_a_session, extract_top_level_cwd,
    generic_keyed_detail, non_empty, required,
};
use crate::source::registry::{
    ChildEndInference, Envelope, FocusChannel, HookDecoding, SessionField, SourceCaps,
    SourceDescriptor, SourceKind, Transcript,
};
use crate::source::{AgentEvent, CopyId, ToolDetail};
use crate::state::TurnKey;

#[cfg(feature = "native")]
mod native;
#[cfg(feature = "native")]
pub use native::PiSource;

/// The Pi source's registry name (its `SourceDescriptor.name`).
pub const SOURCE_NAME: &str = "pi";

pub(crate) const DESCRIPTOR: SourceDescriptor = SourceDescriptor {
    name: SOURCE_NAME,
    display_name: "Pi",
    label_prefix: "pi",
    verified_version: "1.11.0",
    version_probe: Some(&["pi", "--version"]),
    home_env: Some(AGENT_DIR_ENV),
    kind: SourceKind::Agent {
        transcript: Some(Transcript {
            line_decoder: decode_pi_line,
            id_from_path: pi_id_from_path,
            classifier: every_path_a_session,
            head_filter: Some(pi_head),
            meta_file: None,
            cwd_extractor: extract_top_level_cwd,
            parent_extractor: None,
            #[cfg(feature = "native")]
            native: native::TRANSCRIPT,
        }),
        hook: Some(HookDecoding::ClaimsAll {
            envelope: ENVELOPE,
            decode: decode_pi_hook_payload,
            cross_fired: None,
        }),
        caps: SourceCaps {
            // The transcript records no end: a clean exit is the bridge's
            // `session_shutdown` alone (`core/agent-session-runtime.ts:194-200`),
            // so a run without the bridge, or one SIGKILLed before its bridge
            // stamps a pid (which `HookPidWatch` covers only when it did), rides
            // the stale sweep. Pi keeps no for-lifetime fd on the session file:
            // it opens and closes per append (`core/session-manager.ts:1218`).
            exits_can_go_unseen: true,
            // A user message and a text reply decode to no life, and the bridge's
            // `session_start` fires only at a start or a resume
            // (`core/extensions/types.ts:810-816`), so only a tool call's line
            // re-registers a swept session.
            re_registers_each_turn: false,
            // Pi ships no subagent dispatch tool; a tool it does send emits its
            // own line in the parent's stream.
            delegations_are_hook_silent: false,
            child_end_inference: ChildEndInference::None,
            child_hooks_unnamed: false,
            // One ordered stream: the bridge runs IN-PROCESS and each event is
            // one synchronous `spawnSync` call, so its payloads reach the ledger
            // in order. Every run's end is written — `agent_settled` on a normal,
            // an aborted or a retried run alike (`docs/extensions.md`
            // "agent_start / agent_end / agent_settled"), `session_shutdown` on
            // teardown, and the stamped pid's watch on an abrupt exit.
            brackets_turns: true,
        },
        // The bridge extension runs IN-PROCESS (`core/extensions/runner.ts:1-40`),
        // so its stamped `process.pid` IS pi's own — PluginStamp trust.
        focus: FocusChannel::PluginStamp,
    },
    #[cfg(feature = "native")]
    native: native::NATIVE,
};

/// Pi's agent config dir override; `--agent-dir` sets it at startup
/// (`cli/agent-dir-arg.ts:28-31`).
const AGENT_DIR_ENV: &str = "PI_CODING_AGENT_DIR";
/// Pi's custom session storage override (`config.ts:611`; `main.ts:746-749`).
const SESSION_DIR_ENV: &str = "PI_CODING_AGENT_SESSION_DIR";
/// Pi's config dir name (`config.ts:606` from the package's `piConfig`.
const CONFIG_DIR_NAME: &str = ".pi";
const AGENT_SUBDIR: &str = "agent";
const SESSIONS_SUBDIR: &str = "sessions";
const SETTINGS_FILE: &str = "settings.json";

/// The session-directory setting read from the agent dir's `settings.json`
/// (`core/settings-schema.ts:421-425`).
const SESSION_DIR_SETTING: &str = "sessionDir";

/// The subdirectory pi's extension loader scans for modules
/// (`core/extensions/loader.ts:913-916`).
pub(crate) const EXTENSIONS_SUBDIR: &str = "extensions";

/// A `settings.json` is a user-written config, not a log: cap its read so a
/// runaway file cannot balloon the per-poll resolver call.
const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;

/// Pi's `expandTildePath`/`normalizePath` tilde rule (`utils/paths.ts:120-125`):
/// `~` and `~/` (and `~\` on Windows) expand to the home dir; any other value
/// stays verbatim.
fn expand_tilde(raw: PathBuf) -> PathBuf {
    let Some(s) = raw.to_str() else {
        return raw;
    };
    let rest = match s {
        "~" => Some(""),
        _ => s
            .strip_prefix("~/")
            .or_else(|| cfg!(windows).then(|| s.strip_prefix("~\\")).flatten()),
    };
    let (Some(rest), Some(home)) = (rest, crate::platform::user_home_opt()) else {
        return raw;
    };
    if rest.is_empty() {
        home
    } else {
        home.join(rest)
    }
}

/// Pi's agent config dir (`config.ts:637-644`): `PI_CODING_AGENT_DIR` when set
/// (tilde-expanded), else `~/.pi/agent` — no XDG, no APPDATA on any OS.
pub fn pi_agent_dir() -> Option<PathBuf> {
    resolve_pi_agent_dir(
        crate::platform::path_env(AGENT_DIR_ENV),
        crate::platform::user_home_opt(),
    )
}

/// The pure precedence core of [`pi_agent_dir`].
fn resolve_pi_agent_dir(agent_dir_env: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    match agent_dir_env {
        Some(dir) => Some(expand_tilde(dir)),
        None => Some(home?.join(CONFIG_DIR_NAME).join(AGENT_SUBDIR)),
    }
}

/// The directory pi's extension loader scans globally, `pixtuoid.ts`'s parent
/// (`core/extensions/loader.ts:913-916`).
pub fn pi_extensions_dir() -> Option<PathBuf> {
    Some(pi_agent_dir()?.join(EXTENSIONS_SUBDIR))
}

/// Pi's sessions root: `PI_CODING_AGENT_SESSION_DIR`, else the `sessionDir`
/// setting in the agent dir's `settings.json`, else `<agent-dir>/sessions`
/// (`main.ts:746-749`, `config.ts:690-692`). Accepted residual: a
/// `--session-dir` flag or a project-local `.pi/settings.json` sessionDir is
/// per-invocation and this watcher cannot know it; the bridge's `sessionFile`
/// still names the true file, so the session appears, while its tool lines go
/// unread.
#[cfg(feature = "native")]
pub(crate) fn pi_sessions_dir() -> Option<PathBuf> {
    resolve_pi_sessions_dir(
        crate::platform::path_env(SESSION_DIR_ENV),
        pi_settings_session_dir(),
        pi_agent_dir(),
    )
}

/// The pure precedence core of [`pi_sessions_dir`].
#[cfg(feature = "native")]
fn resolve_pi_sessions_dir(
    sessions_env: Option<PathBuf>,
    settings_session_dir: Option<PathBuf>,
    agent_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    sessions_env
        .map(expand_tilde)
        .or_else(|| settings_session_dir.map(expand_tilde))
        .or_else(|| Some(agent_dir?.join(SESSIONS_SUBDIR)))
}

/// The `sessionDir` string from the agent dir's `settings.json`, `None` when
/// the file is absent, unreadable, unparsable or names none.
#[cfg(feature = "native")]
fn pi_settings_session_dir() -> Option<PathBuf> {
    let path = pi_agent_dir()?.join(SETTINGS_FILE);
    let bytes = crate::source::read_bounded_bytes(&path, MAX_SETTINGS_BYTES).ok()?;
    let doc: Value = serde_json::from_slice(&bytes).ok()?;
    let dir = doc.get(SESSION_DIR_SETTING)?.as_str()?;
    (!dir.trim().is_empty()).then(|| PathBuf::from(dir))
}

/// Pi's loader takes a file as a session only when its first PARSED record
/// (blank and malformed lines skipped) is a `session` header with a string `id`
/// (`core/session-manager.ts:652-678`). A prefix with no parseable record
/// decides nothing: the header that does may still arrive.
pub(crate) fn pi_head(head: &[u8]) -> HeadVerdict {
    use crate::source::admit::{lines, whole};
    let parse = |line: std::result::Result<&str, std::str::Utf8Error>| {
        line.ok()
            .and_then(|l| serde_json::from_str::<Value>(l).ok())
    };
    match lines(whole(head)).filter_map(parse).next() {
        Some(v) if v["type"] == SESSION && v["id"].is_string() => HeadVerdict::Admits,
        Some(_) => HeadVerdict::Refuses,
        None => HeadVerdict::Undecided,
    }
}

/// Whether `s` is the file-name timestamp pi derives
/// (`timestamp.replace(/[:.]/g, "-")`, `core/session-manager.ts:1101`): an ISO
/// 8601 instant with `:` and `.` replaced by `-`, `YYYY-MM-DDTHH-MM-SS-mmmZ`.
fn looks_like_file_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 24 || b[10] != b'T' || b[23] != b'Z' {
        return false;
    }
    for (i, c) in b.iter().enumerate() {
        if matches!(i, 4 | 7 | 13 | 16 | 19) {
            if *c != b'-' {
                return false;
            }
        } else if !matches!(i, 10 | 23) && !c.is_ascii_digit() {
            return false;
        }
    }
    true
}

/// AgentId key: the session id of the file name stem `<fileTimestamp>_<id>`
/// (`core/session-manager.ts:1101-1102`). The timestamp carries no `_`, so the
/// FIRST `_` splits it, even when a custom `--session-id` holds one; a file
/// whose name has no timestamp prefix (an explicit `--session` path) keeps its
/// whole stem, so two such files never fold onto a shared suffix.
/// Also the `session_id` [`decode_pi_line`] mints, so its `SessionStart` and
/// the watcher's first-sight one agree on one key.
pub fn pi_id_from_path(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    match stem.split_once('_') {
        Some((stamp, id)) if looks_like_file_timestamp(stamp) => id.to_string(),
        _ => stem.to_string(),
    }
}

/// The header line (first record of every session file).
const SESSION: &str = "session";

/// A conversation entry: `role:"assistant"` content carries `toolCall` blocks
/// (`{id,name,arguments}`); `role:"toolResult"` closes one by `toolCallId`.
const MESSAGE: &str = "message";

/// A model call outside the conversation (`docs/session-format.md` "UsageEntry"),
/// its `usage` a turn's shape. Its fresh spend is input + cacheWrite + output:
/// `input` EXCLUDES the cache share (`input = promptTokens - cacheRead -
/// cacheWrite`, `packages/ai/src/api/openai-completions.ts:1487-1496`).
const USAGE_ENTRY: &str = "usage";

/// The user's session display name (`/name`, `--name`, `pi.setSessionName()`),
/// the only human-readable name a session has (`docs/session-format.md`
/// "SessionInfoEntry").
const SESSION_INFO: &str = "session_info";
const NAME_FIELD: &str = "name";

/// A `--thinking` change, forwarded RAW: the dossier shows the wire's own word.
const THINKING_LEVEL_CHANGE: &str = "thinking_level_change";

const ROLE_ASSISTANT: &str = "assistant";
const ROLE_TOOL_RESULT: &str = "toolResult";
const BLOCK_TOOL_CALL: &str = "toolCall";

/// `prefix·<text>` at the label cap — the ONE place pi assembles a
/// content-derived label, so nothing bypasses the bound that keeps an untrusted
/// string out of the painter and the headless summary. The prefix is read from
/// the registry, never hardcoded (invariant #3).
fn pi_label(source: &str, text: &str) -> String {
    let prefix = crate::source::decoder::label_prefix_for(source);
    crate::state::SlotLabel::join(prefix, &ellipsize(text, MAX_DECODED_FIELD_CHARS))
}

/// The entry's id and timestamp, then `tail`: unique across pi's transcripts,
/// which an entry id alone is not (8 hex chars), and kept by a fork/clone,
/// which copies each entry into its new file
/// (`core/session-manager.ts:1101-1102`, fork copies at `:1722-1723`).
fn entry_copy(entry: &serde_json::Map<String, Value>, tail: &str) -> Option<String> {
    let id = non_empty(entry, "id")?;
    let stamp = non_empty(entry, "timestamp")?;
    Some(format!("{id}@{stamp}{tail}"))
}

/// The fresh spend (see [`USAGE_ENTRY`]) of the `usage` its `entry` carries.
fn pi_usage(
    acting: AgentId,
    entry: &serde_json::Map<String, Value>,
    usage: Option<&Value>,
) -> Option<AgentEvent> {
    let usage = usage?.as_object()?;
    let field = |k: &str| usage.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
    let fresh = field("input")
        .saturating_add(field("cacheWrite"))
        .saturating_add(field("output"));
    (fresh > 0).then(|| AgentEvent::Usage {
        agent_id: acting,
        fresh_tokens: fresh,
        reading_id: non_empty(entry, "id").map(str::to_owned),
        copy_id: entry_copy(entry, "").map(CopyId::new),
    })
}

/// Decode one pi session JSONL line into zero or more `AgentEvent`s.
/// Unknown entry types / roles and malformed shapes return `vec![]` — pi's own
/// loader skips malformed lines (`core/session-manager.ts:619-627`).
pub fn decode_pi_line(transcript_path: &str, source: &str, v: Value) -> Vec<AgentEvent> {
    let path = Path::new(transcript_path);
    let acting = AgentId::from_parts(source, &pi_id_from_path(path));
    let Some(obj) = v.as_object() else {
        return vec![];
    };
    let kind = obj.get("type").and_then(|s| s.as_str()).unwrap_or("");

    match kind {
        SESSION => {
            let cwd = required(source, SESSION, "cwd", |k| obj.get(k)?.as_str()).unwrap_or("");
            vec![AgentEvent::SessionStart {
                agent_id: acting,
                source: source.to_string(),
                session_id: pi_id_from_path(path),
                cwd: PathBuf::from(cwd),
                // A fork/clone's header `parentSession` is the session it was
                // copied from, a sibling human session, not a subagent parent.
                parent_id: None,
            }]
        }
        MESSAGE => {
            let Some(msg) = obj.get("message") else {
                return vec![];
            };
            match msg.get("role").and_then(|r| r.as_str()) {
                Some(ROLE_ASSISTANT) => {
                    let mut out: Vec<AgentEvent> = AgentEvent::model_info(
                        acting,
                        msg.get("model").and_then(|m| m.as_str()),
                        msg.get("thinkingLevel").and_then(|l| l.as_str()),
                    )
                    .into_iter()
                    .collect();
                    out.extend(pi_usage(acting, obj, msg.get("usage")));
                    let Some(blocks) = msg.get("content").and_then(|c| c.as_array()) else {
                        return out;
                    };
                    for (index, b) in blocks.iter().enumerate().filter(|(_, b)| {
                        b.get("type").and_then(|t| t.as_str()) == Some(BLOCK_TOOL_CALL)
                    }) {
                        let Some(id) =
                            required(source, BLOCK_TOOL_CALL, "id", |k| b.get(k)?.as_str())
                        else {
                            continue;
                        };
                        let name =
                            required(source, BLOCK_TOOL_CALL, "name", |k| b.get(k)?.as_str())
                                .unwrap_or("");
                        out.push(AgentEvent::ToolUseStart {
                            agent_id: acting,
                            tool_use_id: Some(id.to_string()),
                            detail: Some(pi_tool_detail(name, b.get("arguments"))),
                            // The provider mints the call's id, and a local model's
                            // need not be unique.
                            copy_id: entry_copy(obj, &format!("#{index}")).map(CopyId::new),
                        });
                    }
                    out
                }
                Some(ROLE_TOOL_RESULT) => {
                    let Some(tool_call_id) =
                        required(source, ROLE_TOOL_RESULT, "toolCallId", |k| {
                            msg.get(k)?.as_str()
                        })
                    else {
                        return vec![];
                    };
                    vec![AgentEvent::ToolUseEnd {
                        agent_id: acting,
                        tool_use_id: Some(tool_call_id.to_string()),
                    }]
                }
                // user / system / custom — not sprite-visible.
                _ => vec![],
            }
        }
        USAGE_ENTRY => pi_usage(acting, obj, obj.get(USAGE_ENTRY))
            .into_iter()
            .collect(),
        THINKING_LEVEL_CHANGE => AgentEvent::model_info(
            acting,
            None,
            obj.get("thinkingLevel").and_then(|l| l.as_str()),
        )
        .into_iter()
        .collect(),
        SESSION_INFO => match non_empty(obj, NAME_FIELD) {
            Some(name) => vec![AgentEvent::Rename {
                agent_id: acting,
                label: pi_label(source, name),
            }],
            None => vec![],
        },
        // Not sprite-visible (`model_change` among them: every assistant message
        // re-stamps its bare `model` anyway).
        _ => vec![],
    }
}

/// Pi's tool-detail dispatch: pi's own tools key on `command`/`path`/
/// `pattern`. Pi ships no subagent dispatch tool, so none becomes Task by name.
fn pi_tool_detail(tool: &str, args: Option<&Value>) -> ToolDetail {
    const KEYS: &[&str] = &["command", "pattern", "path", "query"];
    generic_keyed_detail(tool, args, KEYS)
}

// --- extension-bridge hook payloads ----------------------------------------

/// The bridge extension's lifecycle event names, verbatim from pi's extension
/// API (`core/extensions/types.ts:810-816`, `:879-884`), forwarded by
/// `install/pi_extension.ts`.
const HOOK_SESSION_START: &str = "session_start";
const HOOK_SESSION_SHUTDOWN: &str = "session_shutdown";
/// A low-level agent run begins (`docs/extensions.md`
/// "agent_start / agent_end / agent_settled").
const HOOK_AGENT_START: &str = "agent_start";
/// The run is over: pi will not continue it by itself, retries, compaction and
/// queued follow-ups included, and an aborted run reaches it too (`:662-696`).
const HOOK_AGENT_SETTLED: &str = "agent_settled";

/// The run key the bridge mints, since neither agent event carries one and both
/// brackets of one run must name the same turn. Pinned to
/// `install/pi_extension.ts` by its selftest, through
/// `the_plugin_contract_is_the_committed_file`.
#[doc(hidden)]
pub const TURN: &str = "turn";

/// The hook event types this decoder turns into events, pinned to the dispatch arms by
/// `every_exported_set_is_exactly_its_dispatch_arms` and to the TS
/// extension's registrations by its selftest, through `the_plugin_contract_is_the_committed_file`.
#[cfg(any(test, feature = "harness"))]
#[doc(hidden)]
pub const DECODED_HOOK_EVENTS: &[&str] = &[
    HOOK_SESSION_START,
    HOOK_SESSION_SHUTDOWN,
    HOOK_AGENT_START,
    HOOK_AGENT_SETTLED,
];

/// Where the bridge extension's payload (`install/pi_extension.ts`) names its
/// event and session. Its session is `sessionId` (`getSessionId(): string`,
/// `core/session-manager.ts:1183-1185`); a `sessionFile`, when there is one,
/// keys it instead ([`decode_pi_hook_payload`]).
const ENVELOPE: Envelope = Envelope {
    event_field: "type",
    session_field: SessionField {
        within: None,
        field: "sessionId",
    },
};

/// The file a session persists to, `None` before pi allocates one
/// (`getSessionFile(): string | undefined`, `core/session-manager.ts:1186-1188`).
const SESSION_FILE: &str = "sessionFile";

/// Decode one bridge-extension payload (already routed here by
/// `_pixtuoid_source == "pi"`). An unknown `type` is a stale installed
/// extension's, the drift `verify_schema` reports.
///
/// Identity: `sessionFile` (the ALLOCATED path — pi exposes it before the lazy
/// persist materializes the JSONL, `core/session-manager.ts:1085-1104`) through
/// the watcher's own `normalize_path_key` fold then [`pi_id_from_path`], so both
/// transports mint ONE AgentId per session. `sessionId` covers `--no-session`
/// (`docs/cli.md` "Sessions"), where no transcript will ever exist.
///
/// On a session replacement pi emits `session_shutdown` for the old session,
/// then `session_start` for the new one (`core/agent-session-runtime.ts:190-200`,
/// `:435-465`); the End is the shutdown's alone, so this start names no previous
/// file.
///
/// The start arm trails an [`AgentEvent::Identity`]: the router stamps pids onto
/// Identity events only, and the focus stamp must arm from BIRTH to cover a
/// bridge-only (never-persisted) session — the exit watch needs no help,
/// `SessionStart` is already a bind target.
///
/// # Errors
///
/// If the payload names neither `sessionFile` nor `sessionId`.
pub(crate) fn decode_pi_hook_payload(hook: &Hook<'_>) -> Result<Option<Vec<AgentEvent>>> {
    let (obj, ty) = (hook.obj, hook.event);
    let key = pi_hook_session_key(hook)?;
    let agent_id = AgentId::from_parts(SOURCE_NAME, &key);
    let cwd = || {
        obj.get("cwd")
            .and_then(|c| c.as_str())
            .map(std::path::PathBuf::from)
    };
    let identity = || AgentEvent::identity(agent_id, SOURCE_NAME, key.clone(), cwd());

    // Opaque, not a `Seq`: the key is minted per process, so a resumed session
    // file's fresh keys name no order against the dead life's.
    let turn = || non_empty(obj, TURN).map(|k| TurnKey::Id(k.into()));

    Ok(Some(match ty {
        HOOK_SESSION_START => vec![
            AgentEvent::SessionStart {
                agent_id,
                source: SOURCE_NAME.to_string(),
                session_id: key.clone(),
                cwd: cwd().unwrap_or_default(),
                parent_id: None,
            },
            identity(),
        ],
        HOOK_SESSION_SHUTDOWN => vec![
            // Teardown ends a run still in flight, so its turn closes here and
            // not with the slot's exit walk.
            AgentEvent::turn_end(agent_id),
            AgentEvent::SessionEnd {
                agent_id,
                as_child: false,
            },
        ],
        HOOK_AGENT_START => required(SOURCE_NAME, ty, TURN, |_| turn())
            .map(|turn| AgentEvent::TurnStart { agent_id, turn })
            .into_iter()
            .collect(),
        HOOK_AGENT_SETTLED => vec![match turn() {
            Some(turn) => AgentEvent::keyed_turn_end(agent_id, turn),
            None => AgentEvent::turn_end(agent_id),
        }],
        _ => return Ok(None),
    }))
}

/// The session key for one hook payload: the folded `sessionFile`'s
/// [`pi_id_from_path`], else the bare `sessionId`.
fn pi_hook_session_key(hook: &Hook<'_>) -> Result<String> {
    if let Some(file) = non_empty(hook.obj, SESSION_FILE) {
        let folded = crate::id::normalize_path_key(file);
        return Ok(pi_id_from_path(Path::new(&folded)));
    }
    Ok(hook.session()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::decoder::test_decode;
    use serde_json::json;

    const STEM: &str = "2026-12-22T07-16-18-455Z_01a29c9b-af97-7601-a968-ebc772354efb";

    fn transcript(name: &str) -> String {
        format!("/home/u/.pi/agent/sessions/--home-u-proj--/{name}.jsonl")
    }

    fn decode_line(path: &str, v: Value) -> Vec<AgentEvent> {
        decode_pi_line(path, SOURCE_NAME, v)
    }

    fn hook(v: Value) -> crate::source::decoder::DecodeResult<Vec<AgentEvent>> {
        test_decode(SOURCE_NAME, &v)
    }

    #[test]
    fn a_session_file_name_yields_its_session_id_and_nothing_else_does() {
        assert_eq!(
            pi_id_from_path(Path::new(&transcript(STEM))),
            "01a29c9b-af97-7601-a968-ebc772354efb"
        );
        // A custom --session-id may hold an underscore; the timestamp cannot.
        let custom = format!(
            "{}_my_session",
            STEM.split_once('_').map_or(STEM, |(s, _)| s)
        );
        assert_eq!(
            pi_id_from_path(Path::new(&transcript(&custom))),
            "my_session"
        );
        // An explicit --session path keeps its whole stem.
        assert_eq!(
            pi_id_from_path(Path::new("/tmp/my_session.jsonl")),
            "my_session"
        );
        assert_eq!(pi_id_from_path(Path::new("/tmp/a_b.jsonl")), "a_b");
    }

    #[test]
    fn the_head_filter_admits_only_a_session_header() {
        let head = |body: &str| pi_head(body.as_bytes());
        assert_eq!(
            head(&format!(
                "{}\n",
                json!({"type":"session","id":"u","cwd":"/r"})
            )),
            HeadVerdict::Admits
        );
        assert_eq!(head("not-json\n"), HeadVerdict::Undecided);
        assert_eq!(
            head(&format!("{}\n", json!({"type":"message","message":{}}))),
            HeadVerdict::Refuses
        );
        assert_eq!(
            head(&format!("{}\n", json!({"type":"session"}))),
            HeadVerdict::Refuses
        );
        // Blank and malformed lines are skipped, as pi's loader skips them.
        let mixed = format!("\nnot-json\n{}\n", json!({"type":"session","id":"u"}));
        assert_eq!(head(&mixed), HeadVerdict::Admits);
        // A torn last line with no newline decides nothing.
        assert_eq!(
            head(r#"{"type":"session","id":"u"}"#),
            HeadVerdict::Undecided
        );
    }

    #[test]
    fn a_session_header_registers_and_messages_decode_their_items() {
        let path = transcript(STEM);
        let id = AgentId::from_parts(SOURCE_NAME, "01a29c9b-af97-7601-a968-ebc772354efb");
        let events = decode_line(
            &path,
            json!({"type":"session","version":3,"id":"01a29c9b-af97-7601-a968-ebc772354efb","timestamp":"2026-12-22T07:16:18.455Z","cwd":"/home/u/proj"}),
        );
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::SessionStart { agent_id, source, session_id, cwd, parent_id: None }]
                if *agent_id == id && source == SOURCE_NAME && session_id == "01a29c9b-af97-7601-a968-ebc772354efb" && cwd == Path::new("/home/u/proj")
        ));

        let events = decode_line(
            &path,
            json!({"type":"message","id":"e1","timestamp":"2026-12-22T07:16:30.000Z",
                "message":{"role":"assistant","model":"gpt-4.1","thinkingLevel":"high",
                    "content":[{"type":"text","text":"hi"},{"type":"toolCall","id":"call_1","name":"bash","arguments":{"command":"ls"}}],
                    "usage":{"input":10,"output":5,"cacheRead":100,"cacheWrite":2}}}),
        );
        assert!(events.iter().any(|e| matches!(e, AgentEvent::ModelInfo { model: Some(m), effort: Some(e), .. } if m == "gpt-4.1" && e == "high")));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Usage { fresh_tokens: 17, reading_id: Some(r), .. } if r == "e1")));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolUseStart { tool_use_id: Some(c), detail: Some(d), copy_id: Some(_), .. } if c == "call_1" && d.display() == "bash: ls")));

        let events = decode_line(
            &path,
            json!({"type":"message","id":"e2","timestamp":"2026-12-22T07:16:31.000Z",
                "message":{"role":"toolResult","toolCallId":"call_1","toolName":"bash","content":[{"type":"text","text":"out"}],"isError":false}}),
        );
        assert!(
            matches!(events.as_slice(), [AgentEvent::ToolUseEnd { tool_use_id: Some(c), .. }] if c == "call_1")
        );
    }

    #[test]
    fn a_custom_message_id_keeps_its_own_value_and_unknown_lines_decode_to_nothing() {
        let path = transcript(&format!(
            "{}_my_session",
            STEM.split_once('_').map_or(STEM, |(s, _)| s)
        ));
        assert_eq!(pi_id_from_path(Path::new(&path)), "my_session");
        let acting = AgentId::from_parts(SOURCE_NAME, "my_session");
        let events = decode_line(
            &path,
            json!({"type":"session","version":3,"id":"x","timestamp":"t","cwd":"/r"}),
        );
        assert!(events.iter().any(|e| matches!(e, AgentEvent::SessionStart { agent_id, session_id, .. } if *agent_id == acting && session_id == "my_session")));
        for v in [
            json!({"type":"user"}),
            json!({"type":"compaction","summary":"s"}),
            json!({"type":"message","message":{"role":"user","content":"hi"}}),
            json!({"type":"message","message":{"role":"system","content":""}}),
            json!({"type":"custom","customType":"x","data":{}}),
            json!({"type":"label","label":"x"}),
            json!("not an object"),
        ] {
            assert!(decode_line(&path, v).is_empty());
        }
    }

    #[test]
    fn session_info_and_thinking_level_decode_to_a_rename_and_an_effort() {
        let path = transcript(STEM);
        let events = decode_line(
            &path,
            json!({"type":"session_info","id":"e1","timestamp":"2026-12-22T07:17:00.000Z","name":"Refactor auth"}),
        );
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::Rename { label, .. }] if label == "pi\u{b7}Refactor auth"
        ));
        let events = decode_line(
            &path,
            json!({"type":"thinking_level_change","id":"e2","timestamp":"2026-12-22T07:17:01.000Z","thinkingLevel":"xhigh"}),
        );
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::ModelInfo { effort: Some(e), model: None, .. }] if e == "xhigh"
        ));
        let events = decode_line(
            &path,
            json!({"type":"usage","id":"e3","timestamp":"2026-12-22T07:17:02.000Z","kind":"cache_warm",
                "usage":{"input":1,"output":2,"cacheRead":9,"cacheWrite":3}}),
        );
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::Usage {
                fresh_tokens: 6,
                ..
            }]
        ));
    }

    #[test]
    fn hook_payloads_key_on_the_file_stem_then_the_bare_session_id() {
        let file = transcript(STEM);
        let events = hook(json!({
            "_pixtuoid_source": "pi",
            "type": "session_start",
            "sessionFile": file,
            "sessionId": "01a29c9b-af97-7601-a968-ebc772354efb",
            "cwd": "/home/u/proj"
        }))
        .expect("decodes");
        let id = AgentId::from_parts(SOURCE_NAME, "01a29c9b-af97-7601-a968-ebc772354efb");
        assert!(
            matches!(events[0], AgentEvent::SessionStart { agent_id, parent_id: None, .. } if agent_id == id)
        );
        assert!(
            matches!(events[1], AgentEvent::Identity { agent_id, pid: None, .. } if agent_id == id)
        );

        let events = hook(json!({
            "_pixtuoid_source": "pi",
            "type": "session_shutdown",
            "sessionFile": file,
            "sessionId": "01a29c9b-af97-7601-a968-ebc772354efb"
        }))
        .expect("decodes");
        assert!(
            matches!(events.as_slice(), [AgentEvent::TurnEnd { agent_id: t, turn: None }, AgentEvent::SessionEnd { agent_id, as_child: false }] if *agent_id == id && *t == id)
        );

        // --no-session: no file, the bare sessionId keys it.
        let events = hook(json!({
            "_pixtuoid_source": "pi",
            "type": "session_start",
            "sessionId": "eph-1",
            "cwd": "/r"
        }))
        .expect("decodes");
        let eph = AgentId::from_parts(SOURCE_NAME, "eph-1");
        assert!(matches!(events[0], AgentEvent::SessionStart { agent_id, .. } if agent_id == eph));
    }

    /// The bridge's run brackets: one keyed `TurnStart`/`TurnEnd` pair per run,
    /// an opaque key (a resumed file's keys name no order), and a settled one
    /// whose key is missing still ends whatever is open.
    #[test]
    fn a_runs_brackets_pair_on_the_bridges_key() {
        let turn = |ty: &str, key: Option<&str>| {
            let mut v = json!({
                "_pixtuoid_source": "pi",
                "type": ty,
                "sessionFile": transcript(STEM),
                "sessionId": "01a29c9b-af97-7601-a968-ebc772354efb",
            });
            if let Some(k) = key {
                v[TURN] = json!(k);
            }
            hook(v).expect("decodes")
        };
        let id = AgentId::from_parts(SOURCE_NAME, "01a29c9b-af97-7601-a968-ebc772354efb");
        assert!(matches!(
            turn("agent_start", Some("1.2.3")).as_slice(),
            [AgentEvent::TurnStart { agent_id, turn }] if *agent_id == id && *turn == TurnKey::Id("1.2.3".into())
        ));
        assert!(matches!(
            turn("agent_settled", Some("1.2.3")).as_slice(),
            [AgentEvent::TurnEnd { agent_id, turn: Some(t) }] if *agent_id == id && *t == TurnKey::Id("1.2.3".into())
        ));
        assert!(matches!(
            turn("agent_settled", None).as_slice(),
            [AgentEvent::TurnEnd { turn: None, .. }]
        ));
        // A start naming no key cannot open one, and opens nothing.
        assert!(turn("agent_start", None).is_empty());
    }

    #[test]
    fn unknown_hook_events_and_missing_keys_fail_closed() {
        assert!(
            hook(json!({
                "_pixtuoid_source": "pi",
                "type": "session_before_switch",
                "sessionId": "s"
            }))
            .is_err()
        );
        assert!(
            hook(json!({"_pixtuoid_source": "pi", "type": "session_start"})).is_err(),
            "a payload naming neither file nor id cannot key a session"
        );
    }

    #[test]
    fn tool_detail_keys_on_pi_s_argument_names() {
        for (tool, args, want) in [
            ("bash", json!({"command":"ls -la"}), "bash: ls -la"),
            (
                "read",
                json!({"path":"/repo/a.rs","offset":1}),
                "read: /repo/a.rs",
            ),
            ("edit", json!({"path":"/repo/b.rs"}), "edit: /repo/b.rs"),
            ("write", json!({"path":"/repo/c.rs"}), "write: /repo/c.rs"),
            ("grep", json!({"pattern":"todo","path":"src"}), "grep: todo"),
            ("ls", json!({"path":"."}), "ls: ."),
            ("unknown", json!({}), "unknown"),
        ] {
            assert_eq!(pi_tool_detail(tool, Some(&args)).display(), want);
        }
        // Pi ships no subagent dispatch tool: no tool name becomes Task.
        assert!(!pi_tool_detail("task", None).is_task());
        assert!(!pi_tool_detail("subagent", None).is_task());
    }

    #[cfg(feature = "native")]
    #[test]
    fn the_agent_dir_honors_pi_coding_agent_dir_and_the_home_default() {
        let home = tempfile::tempdir().unwrap();
        let h = Some(home.path().to_path_buf());
        assert_eq!(
            resolve_pi_agent_dir(None, h.clone()),
            Some(home.path().join(".pi").join("agent"))
        );
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        assert_eq!(resolve_pi_agent_dir(Some(dir.clone()), h), Some(dir));
        assert_eq!(resolve_pi_agent_dir(None, None), None);
    }

    #[cfg(feature = "native")]
    #[test]
    fn the_sessions_dir_takes_env_then_setting_then_the_agent_dir_and_expands_tilde() {
        let home = tempfile::tempdir().unwrap();
        let pinned = [
            ("HOME", Some(home.path().as_os_str())),
            ("USERPROFILE", Some(home.path().as_os_str())),
        ];
        temp_env::with_vars(pinned, || {
            assert_eq!(
                resolve_pi_sessions_dir(None, None, Some(PathBuf::from("/custom/agent"))),
                Some(PathBuf::from("/custom/agent").join("sessions"))
            );
            assert_eq!(
                resolve_pi_sessions_dir(
                    Some(PathBuf::from("/env/sess")),
                    Some(PathBuf::from("/set/sess")),
                    Some(PathBuf::from("/custom/agent"))
                ),
                Some(PathBuf::from("/env/sess"))
            );
            assert_eq!(
                resolve_pi_sessions_dir(
                    None,
                    Some(PathBuf::from("/set/sess")),
                    Some(PathBuf::from("/custom/agent"))
                ),
                Some(PathBuf::from("/set/sess"))
            );
            assert_eq!(
                expand_tilde(PathBuf::from("~/sess")),
                home.path().join("sess")
            );
            assert_eq!(expand_tilde(PathBuf::from("~")), home.path().to_path_buf());
            assert_eq!(
                expand_tilde(PathBuf::from("~other/x")),
                PathBuf::from("~other/x")
            );
        });
    }

    #[cfg(feature = "native")]
    #[test]
    fn a_settings_session_dir_moves_the_root_while_the_env_still_wins() {
        let home = tempfile::tempdir().unwrap();
        let agent = home.path().join(".pi").join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(
            agent.join(SETTINGS_FILE),
            r#"{"sessionDir":"~/custom-pi-sessions"}"#,
        )
        .unwrap();
        let vars = [
            ("PI_CODING_AGENT_DIR", Some(agent.as_os_str())),
            ("PI_CODING_AGENT_SESSION_DIR", None),
            ("HOME", Some(home.path().as_os_str())),
            ("USERPROFILE", Some(home.path().as_os_str())),
        ];
        temp_env::with_vars(vars, || {
            assert_eq!(
                pi_sessions_dir(),
                Some(home.path().join("custom-pi-sessions"))
            );
        });
        temp_env::with_vars(
            [
                ("PI_CODING_AGENT_DIR", Some(agent.as_os_str())),
                (
                    "PI_CODING_AGENT_SESSION_DIR",
                    Some("/override-sessions".as_ref()),
                ),
                ("HOME", Some(home.path().as_os_str())),
                ("USERPROFILE", Some(home.path().as_os_str())),
            ],
            || {
                assert_eq!(pi_sessions_dir(), Some(PathBuf::from("/override-sessions")));
            },
        );
        // A malformed settings.json leaves the default root.
        std::fs::write(agent.join(SETTINGS_FILE), "{ not json").unwrap();
        temp_env::with_vars(
            [
                ("PI_CODING_AGENT_DIR", Some(agent.as_os_str())),
                ("PI_CODING_AGENT_SESSION_DIR", None),
                ("HOME", Some(home.path().as_os_str())),
                ("USERPROFILE", Some(home.path().as_os_str())),
            ],
            || {
                assert_eq!(pi_sessions_dir(), Some(agent.join("sessions")));
            },
        );
    }

    #[cfg(feature = "native")]
    #[test]
    fn the_extensions_dir_sits_under_the_agent_dir() {
        let home = tempfile::tempdir().unwrap();
        let agent = home.path().join("agent");
        temp_env::with_vars(
            [
                ("PI_CODING_AGENT_DIR", Some(agent.as_os_str())),
                ("HOME", Some(home.path().as_os_str())),
                ("USERPROFILE", Some(home.path().as_os_str())),
            ],
            || {
                assert_eq!(pi_extensions_dir(), Some(agent.join("extensions")));
            },
        );
    }

    #[test]
    fn the_file_timestamp_shape_is_the_iso_one_with_punctuation_replaced() {
        assert!(looks_like_file_timestamp("2026-12-22T07-16-18-455Z"));
        assert!(!looks_like_file_timestamp("2026-12-22T07-16-18-455"));
        assert!(!looks_like_file_timestamp("2026-12-22 07-16-18-455Z"));
        assert!(!looks_like_file_timestamp("2026-12-22T07-16-18-45xZ"));
        assert!(!looks_like_file_timestamp(""));
    }
}
