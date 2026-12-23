//! Pi coding agent facts at `earendil-works/pi` v1.11.0.

use super::type_field;
use crate::harness::hermetic::{
    ConfigFile, Package, PerOs, Profile, Scenario, Shape, Surface, Turn, TurnExit,
};
use crate::harness::plan::Placeholder;

/// The scripted model's model id in `models.json` and `--model`.
const MODEL: &str = "gpt-4.1";

pub(crate) const PROFILE: Profile = Profile {
    source: crate::source::pi::SOURCE_NAME,
    // The README's npm route; the release tarballs wrap the binary in `pi/pi`,
    // which no `GithubRelease` member name reaches.
    package: Package::Npm("@earendil-works/pi-coding-agent"),
    plugin_types: &["@earendil-works/pi-coding-agent"],
    // `--provider` requires `--model` (`docs/cli.md` "Models").
    invocation: &[
        "pi",
        "--offline",
        "-p",
        "--provider",
        Placeholder::Provider.as_str(),
        "--model",
        MODEL,
        "-n",
        "hermetic",
        Placeholder::Prompt.as_str(),
    ],
    second_turn: None,
    // Belt-and-braces against the version check and catalog refresh
    // (`docs/environment-variables.md` "Pi Process Configuration").
    env: &[("PI_OFFLINE", "1")],
    homes: &[],
    system_config: PerOs {
        unix: &[],
        windows: &[],
    },
    // Context files load from cwd up to the filesystem root
    // (`core/resource-loader.ts:214-235`, `:275-305`).
    ancestor_config: &[
        "AGENTS.override.md",
        "AGENTS.md",
        "AGENTS.MD",
        "CLAUDE.md",
        "CLAUDE.MD",
    ],
    config: &[ConfigFile {
        home: "PI_CODING_AGENT_DIR",
        path: "models.json",
        template: r#"{
  "providers": {
    "{provider}": {
      "baseUrl": "http://127.0.0.1:{port}/v1",
      "apiKey": "{key}",
      "api": "openai-completions",
      "models": [{ "id": "gpt-4.1" }]
    }
  }
}
"#,
    }],
    scenarios: &[Scenario {
        name: "tool-run",
        shape: Shape::ToolRun,
        surface: Surface::Headless,
        expects: &[
            "session_start",
            "session_shutdown",
            "agent_start",
            "agent_settled",
        ],
        turn: Turn::PROFILE,
    }],
    script_vars: &[],
    not_yet: &[],
    event_name: type_field,
    not_yet_fields: &[],
    not_yet_literals: &[],
    children_inherit_cwd: false,
    result_unseen: false,
    live: None,
    daemon: None,
    server_stop: None,
    // `agent_settled` closes every run, an aborted one included
    // (`docs/extensions.md` "agent_start / agent_end / agent_settled").
    turn_exits: &[TurnExit {
        exit: "agent_settled",
        with: None,
        scenario: "tool-run",
    }],
};
