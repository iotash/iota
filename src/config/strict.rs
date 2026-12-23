//! The key audit: every key of a config document is checked against the layer it was written in, BEFORE the
//! document is decoded (brain page `config-three-layers`).
//!
//! iota used to accept a one-layer config — every key under `providers.<name>` — and split it into the three
//! entries it meant. That layer is gone (there is no released binary whose configs need carrying), and with it
//! the tolerance that made it possible: a key the layer does not own is a config MISTAKE, and the error says
//! which layer owns it rather than silently doing nothing.
//!
//! The audit works on the raw [`Value`] so an error can name the exact coordinate (`agents.coder.tools`), which
//! a `deny_unknown_fields` decode cannot: serde only knows the innermost struct.

use serde_norway::Value;

use crate::config::{AgentMode, ConfigError};
use crate::provider::MODERATION_LEVELS;
use crate::tool::sets::SET_NAMES;

/// The top-level maps.
const TOP_KEYS: [&str; 7] = [
    "providers",
    "models",
    "agents",
    "mcp_servers",
    MOUSE,
    LINK_URLS,
    crate::config::EDITOR,
];
/// The top-level bool: whether the full screen captures the mouse. A terminal setting, not an agent's, so
/// the audit keeps it out of the layers and the typed decode checks its value.
const MOUSE: &str = "mouse";
/// The top-level `auto`/`always`: when a link's address is shown. A terminal setting too.
const LINK_URLS: &str = "link_urls";
/// Every key a `providers.<name>` entry accepts — the ENDPOINT.
const PROVIDER_KEYS: [&str; 3] = ["type", "key", "url"];
/// Every key a `models.<name>` entry accepts.
const MODEL_KEYS: [&str; 14] = [
    "provider",
    "id",
    "context_window",
    "defer_mode",
    "effort",
    "temperature",
    "top_p",
    "max_tokens",
    "image",
    "aspect_ratio",
    "image_size",
    "negative_prompt",
    "json_edits",
    "moderation",
];
/// Every key an `agents.<name>` entry accepts.
const AGENT_KEYS: [&str; 16] = [
    "model",
    "choices",
    "system",
    "system_file",
    "tools",
    "mcp_servers",
    "mode",
    "no_save",
    "notify",
    "description",
    "context_window",
    "effort",
    "temperature",
    "top_p",
    "max_tokens",
    "allow",
];
/// Every key an `mcp_servers.<name>` entry accepts.
const MCP_KEYS: [&str; 11] = [
    "command",
    "args",
    "url",
    "env",
    "headers",
    "defer",
    "auth",
    "client_id",
    "client_secret",
    "redirect_port",
    "tool_timeout_sec",
];

/// Every key a `tools.shell` set accepts.
const SHELL_KEYS: [&str; 2] = ["sandbox", "network"];
/// Every key a `tools.code` set accepts.
const CODE_KEYS: [&str; 1] = ["read_only"];

/// The `section` of a [`RETIRED_KEYS`] row that retires a top-level key.
const TOP: &str = ".";

/// The sentence of a retired `outside_writes:`, at the top level and in an agent alike.
const OUTSIDE_WRITES_GONE: &str = "`outside_writes` was removed — a write outside every root asks the user, and a run with nobody to ask refuses it; delete the key";

/// Keys a redesign retired — `(section, key, replacement)`, `section` being `""` for "any entry of any
/// section", [`TOP`] for the top level and `tools.<set>` for an agent's toolset — and the sentence that tells the user what to write instead, where
/// `{entry}` is the entry's name (`agents.{entry}.allow`). They
/// are checked whatever the key's value, before the "belongs under" table (and, at the top level, before
/// `unknown top-level key`), so the message names the replacement rather than a layer; a key the section
/// still owns never gets here.
const RETIRED_KEYS: [(&str, &str, &str); 10] = [
    (
        "",
        "model",
        "`model` is now a `models:` entry — write `models.<name>: <provider>:<id>` and name it in `agents.<name>.model` (or list it in `choices:`)",
    ),
    // 2026-09-22: the agent's one list split into the model a run starts on and the set it may switch to.
    (
        "agents",
        "models",
        "`models` is now `choices:` (what /model and -M pick from) plus `model:` (the one the run starts on)",
    ),
    (
        "",
        "agent",
        "`agent` is now `mode: agent` on an `agents:` entry",
    ),
    // 2026-11-21: a write outside every root asks, or is refused when nobody can be asked (X-92).
    (TOP, "outside_writes", OUTSIDE_WRITES_GONE),
    ("agents", "outside_writes", OUTSIDE_WRITES_GONE),
    // 2026-11-22: a directory is an `allow:` entry of each agent that may write it (X-91, X-117).
    (
        TOP,
        "write_roots",
        "`write_roots` is now `allow:` on an agent — list each directory in `agents.<name>.allow`, or pass `--allow <dir>` for one run",
    ),
    (
        "agents",
        "write_roots",
        "`write_roots` is now `allow:` — list each directory in `agents.{entry}.allow`",
    ),
    // 2026-11-22: a built-in runs unasked when the agent's `allow:` names it (X-110, X-117).
    (
        "tools.code",
        "auto_write",
        "`auto_write` is now `allow:` — write `allow: [edit_file, write_file]` in `agents.{entry}`",
    ),
    (
        "tools.shell",
        "auto_run",
        "`auto_run` is now `allow:` — write `allow: [shell]` in `agents.{entry}`",
    ),
    // 2026-11-22: a server's tools run unasked when an agent's `allow:` holds `<server>:*` (X-112, X-117).
    (
        "mcp_servers",
        "auto_run",
        "`auto_run` is now `allow:` — write `\"{entry}:*\"` in the `allow:` of each agent that may run its tools without asking",
    ),
];

/// Toolsets that were removed or renamed; anything else unknown gets the generic refusal.
const RETIRED_SETS: [(&str, &str); 2] = [
    (
        "agent",
        "the `agent` toolset is now called `skills` (the word `agent` names a config layer)",
    ),
    (
        "delegate",
        "the `delegate` toolset was removed — run child agents from bash instead (see https://iota.sh/docs/builtin-toolsets)",
    ),
];

/// Checks every key of one decoded document. `Ok(())` means the typed decode that follows will see nothing it
/// would have to ignore.
pub(crate) fn audit(doc: &Value) -> Result<(), ConfigError> {
    let Value::Mapping(top) = doc else {
        // An empty document (`Value::Null`) is a valid empty config; a scalar one fails the typed decode.
        return Ok(());
    };
    for (key, section) in top {
        let Some(name) = key.as_str() else { continue };
        if let Some(hint) = retired(TOP, name) {
            return Err(ConfigError::Key {
                at: name.to_owned(),
                message: hint.to_owned(),
            });
        }
        if !TOP_KEYS.contains(&name) {
            return Err(ConfigError::Key {
                at: name.to_owned(),
                message: format!(
                    "unknown top-level key (want {})",
                    TOP_KEYS.map(|k| format!("{k}:")).join(", ")
                ),
            });
        }
        audit_section(name, section)?;
    }
    Ok(())
}

/// One top-level map: every entry that is a mapping has its keys checked against `section`'s own set.
fn audit_section(section: &str, entries: &Value) -> Result<(), ConfigError> {
    let Value::Mapping(entries) = entries else {
        return Ok(());
    };
    for (key, entry) in entries {
        // A `models:` shorthand (`sonnet: anthropic:claude-x`) is a string, not a mapping; so is a `tools:`
        // value the audit does not own. Only mappings carry keys to check.
        let (Some(name), Value::Mapping(fields)) = (key.as_str(), entry) else {
            continue;
        };
        for (key, value) in fields {
            let Some(key) = key.as_str() else { continue };
            check_key(section, name, key)?;
            if section == "agents" && key == "tools" {
                check_tools(name, value)?;
            }
            if section == "agents" && key == "mode" {
                check_mode(name, value)?;
            }
            if section == "agents" && key == "allow" {
                check_allow(name, value)?;
            }
            if section == "models" && key == "moderation" {
                check_moderation(name, value)?;
            }
        }
    }
    Ok(())
}

/// One `<section>.<entry>.<key>`: accepted, retired (with its replacement), owned by another layer, or unknown.
fn check_key(section: &str, entry: &str, key: &str) -> Result<(), ConfigError> {
    let (own, elsewhere): (&[&str], &[(&str, &[&str])]) = match section {
        "providers" => (
            &PROVIDER_KEYS,
            &[("models", &MODEL_KEYS), ("agents", &AGENT_KEYS)],
        ),
        "models" => (
            &MODEL_KEYS,
            &[("agents", &AGENT_KEYS), ("providers", &PROVIDER_KEYS)],
        ),
        "agents" => (
            &AGENT_KEYS,
            &[("models", &MODEL_KEYS), ("providers", &PROVIDER_KEYS)],
        ),
        _ => (&MCP_KEYS, &[]),
    };
    if own.contains(&key) {
        return Ok(());
    }
    let at = format!("{section}.{entry}.{key}");
    if let Some(hint) = retired(section, key) {
        return Err(ConfigError::Key {
            at,
            message: hint.replace("{entry}", entry),
        });
    }
    // The two overlapping layers (`models:` and `agents:` share the four layered parameters) can never
    // collide here: a key valid in the section it was written in already returned above.
    if let Some((layer, _)) = elsewhere.iter().find(|(_, keys)| keys.contains(&key)) {
        return Err(ConfigError::Key {
            at,
            message: format!(
                "`{key}` belongs under `{layer}:` (see https://iota.sh/docs/config-file)"
            ),
        });
    }
    Err(ConfigError::Key {
        at,
        message: format!("unknown key (want {})", own.join(", ")),
    })
}

/// The sentence of a retired `key` in `section` ([`TOP`] for the top level), if it is one.
fn retired(section: &str, key: &str) -> Option<&'static str> {
    RETIRED_KEYS
        .iter()
        .find(|(s, k, _)| *k == key && (*s == section || (s.is_empty() && section != TOP)))
        .map(|(_, _, hint)| *hint)
}

/// `agents.<name>.tools`: every key names a built-in toolset.
fn check_tools(agent: &str, tools: &Value) -> Result<(), ConfigError> {
    let Value::Mapping(sets) = tools else {
        return Ok(());
    };
    for (key, set) in sets {
        let Some(name) = key.as_str() else { continue };
        if SET_NAMES.contains(&name) {
            check_set(agent, name, set)?;
            continue;
        }
        let at = format!("agents.{agent}.tools.{name}");
        return Err(match RETIRED_SETS.iter().find(|(k, _)| *k == name) {
            Some((_, hint)) => ConfigError::Key {
                at,
                message: (*hint).to_owned(),
            },
            None => ConfigError::Key {
                at,
                message: format!("unknown toolset (want {})", SET_NAMES.join(", ")),
            },
        });
    }
    Ok(())
}

/// `agents.<agent>.tools.<set>`: the keys of a set that has them (`shell`, `code`) — retired (naming `allow:`) or
/// unknown. A set written as anything but a mapping (`shell:`, `code: false`) carries no keys; its value is the
/// set's own decode to judge.
fn check_set(agent: &str, set: &str, fields: &Value) -> Result<(), ConfigError> {
    let own: &[&str] = match set {
        "shell" => &SHELL_KEYS,
        "code" => &CODE_KEYS,
        _ => return Ok(()),
    };
    let Value::Mapping(fields) = fields else {
        return Ok(());
    };
    for (key, _) in fields {
        let Some(key) = key.as_str() else { continue };
        if own.contains(&key) {
            continue;
        }
        let section = format!("tools.{set}");
        // Only a row written for this set: the "any entry of any section" rows retire keys of a layer's entry.
        let hint = RETIRED_KEYS
            .iter()
            .find(|(s, k, _)| *s == section && *k == key);
        let message = match hint {
            Some((_, _, hint)) => hint.replace("{entry}", agent),
            None => format!("unknown key (want {})", own.join(", ")),
        };
        return Err(ConfigError::Key {
            at: format!("agents.{agent}.{section}.{key}"),
            message,
        });
    }
    Ok(())
}

/// `agents.<name>.mode`: one of the three spellings. Checked here so the refusal carries the coordinate and
/// the choices, not the typed decode's `unknown variant` text.
fn check_mode(agent: &str, mode: &Value) -> Result<(), ConfigError> {
    if mode.as_str().is_some_and(|m| AgentMode::NAMES.contains(&m)) {
        return Ok(());
    }
    Err(ConfigError::Key {
        at: format!("agents.{agent}.mode"),
        message: format!("unknown mode (want {})", AgentMode::NAMES.join(", ")),
    })
}

/// `agents.<name>.allow`: a list of strings (docs/design/config-allow.md §3.3) — a single string is refused too,
/// so a grant list that grows by one never changes shape. What each string says is the load's to read
/// (`Config::validate`), with the agent's servers and tools.
fn check_allow(agent: &str, allow: &Value) -> Result<(), ConfigError> {
    let Value::Sequence(entries) = allow else {
        return Err(ConfigError::Key {
            at: format!("agents.{agent}.allow"),
            message: "expected a list".to_owned(),
        });
    };
    match entries.iter().position(|e| !e.is_string()) {
        None => Ok(()),
        Some(i) => Err(ConfigError::Key {
            at: format!("agents.{agent}.allow[{i}]"),
            message: "expected a string (a directory, a built-in tool or <server>:<tool>)"
                .to_owned(),
        }),
    }
}

/// `models.<name>.moderation`: one of the API's two levels, refused in the shape of [`check_mode`].
fn check_moderation(model: &str, level: &Value) -> Result<(), ConfigError> {
    if level
        .as_str()
        .is_some_and(|l| MODERATION_LEVELS.contains(&l))
    {
        return Ok(());
    }
    Err(ConfigError::Key {
        at: format!("models.{model}.moderation"),
        message: format!("unknown moderation (want {})", MODERATION_LEVELS.join(", ")),
    })
}

#[cfg(test)]
mod tests {
    use super::audit;

    /// Audits one document, returning the error text (`""` when it passes).
    fn check(yaml: &str) -> String {
        let doc: serde_norway::Value = serde_norway::from_str(yaml).expect("valid yaml");
        audit(&doc).err().map(|e| e.to_string()).unwrap_or_default()
    }

    #[test]
    fn a_three_layer_document_passes() {
        assert_eq!(
            check(
                "providers:\n  openai: {key: k}\nmodels:\n  gpt: openai:gpt-5\nagents:\n  default:\n    model: gpt\n    choices: [gpt]\n    tools: {code: {}, shell: {}}\n"
            ),
            ""
        );
        // An empty document and an empty section are both fine.
        assert_eq!(check(""), "");
        assert_eq!(check("providers:\nmodels: {}\n"), "");
    }

    #[test]
    fn a_key_of_another_layer_names_that_layer() {
        assert_eq!(
            check("providers:\n  openai: {key: k, system: hi}\n"),
            "providers.openai.system: `system` belongs under `agents:` (see https://iota.sh/docs/config-file)"
        );
        assert_eq!(
            check("providers:\n  openai: {key: k, effort: high}\n"),
            "providers.openai.effort: `effort` belongs under `models:` (see https://iota.sh/docs/config-file)"
        );
        assert_eq!(
            check("agents:\n  a: {model: x, url: https://x}\n"),
            "agents.a.url: `url` belongs under `providers:` (see https://iota.sh/docs/config-file)"
        );
        // The four layered parameters live in BOTH `models:` and `agents:`, so neither reports the other.
        assert_eq!(
            check("models:\n  m: {provider: p, id: i, top_p: 0.5}\n"),
            ""
        );
        assert_eq!(check("agents:\n  a: {choices: [m], top_p: 0.5}\n"), "");
        assert_eq!(
            check("models:\n  m: {provider: p, id: i, context_window: 400k}\n"),
            ""
        );
        assert_eq!(
            check("agents:\n  a: {model: m, context_window: 400k}\n"),
            ""
        );
    }

    #[test]
    fn moderation_is_a_model_key_with_two_levels() {
        for level in ["auto", "low"] {
            assert_eq!(
                check(&format!(
                    "models:\n  m: {{provider: p, id: i, moderation: {level}}}\n"
                )),
                ""
            );
        }
        for level in ["high", "Low", "\"\"", "1", "true", "~", "[low]"] {
            assert_eq!(
                check(&format!(
                    "models:\n  m: {{provider: p, id: i, moderation: {level}}}\n"
                )),
                "models.m.moderation: unknown moderation (want auto, low)",
                "level {level}"
            );
        }
        for (yaml, at) in [
            ("agents:\n  a: {model: m, moderation: low}\n", "agents.a"),
            (
                "providers:\n  v: {type: images, moderation: low}\n",
                "providers.v",
            ),
        ] {
            assert_eq!(
                check(yaml),
                format!(
                    "{at}.moderation: `moderation` belongs under `models:` (see https://iota.sh/docs/config-file)"
                )
            );
        }
    }

    #[test]
    fn retired_keys_name_their_replacement() {
        assert_eq!(
            check("providers:\n  openai: {key: k, model: gpt-4o}\n"),
            "providers.openai.model: `model` is now a `models:` entry — write `models.<name>: <provider>:<id>` and name it in `agents.<name>.model` (or list it in `choices:`)"
        );
        assert_eq!(
            check("providers:\n  openai: {key: k, agent: true}\n"),
            "providers.openai.agent: `agent` is now `mode: agent` on an `agents:` entry"
        );
        // The agent's old one list, split in two on 2026-09-22.
        assert_eq!(
            check("agents:\n  a: {models: [m]}\n"),
            "agents.a.models: `models` is now `choices:` (what /model and -M pick from) plus `model:` (the one the run starts on)"
        );
        // …and that hint is the agent layer's alone: elsewhere `models` is simply not a key.
        assert_eq!(
            check("providers:\n  openai: {key: k, models: [m]}\n"),
            "providers.openai.models: unknown key (want type, key, url)"
        );
        // `model` IS a key of the agent layer now, so only the other layers retire it.
        assert_eq!(check("agents:\n  a: {model: m}\n"), "");
    }

    #[test]
    fn unknown_keys_are_refused_wherever_they_are() {
        assert_eq!(
            check("providers:\n  openai: {kye: k}\n"),
            "providers.openai.kye: unknown key (want type, key, url)"
        );
        assert_eq!(
            check("agnets:\n  a: {}\n"),
            "agnets: unknown top-level key (want providers:, models:, agents:, mcp_servers:, mouse:, link_urls:, editor:)"
        );
        assert_eq!(
            check("mcp_servers:\n  fs: {commadn: npx}\n"),
            "mcp_servers.fs.commadn: unknown key (want command, args, url, env, headers, defer, auth, client_id, client_secret, redirect_port, tool_timeout_sec)"
        );
    }

    /// `mcp_servers.<n>.auto_run` is retired whatever its value, naming the entry each agent's `allow:` takes —
    /// §7's text (docs/design/config-allow.md) with the server's own name; an agent or a model never had the key,
    /// and there it is simply unknown.
    #[test]
    fn a_servers_auto_run_names_each_agents_allow() {
        for value in ["true", "false", "no", "null", "[]"] {
            assert_eq!(
                check(&format!(
                    "mcp_servers:\n  github: {{command: gh-mcp, auto_run: {value}}}\n"
                )),
                "mcp_servers.github.auto_run: `auto_run` is now `allow:` — write `\"github:*\"` in the `allow:` of each agent that may run its tools without asking",
                "{value}"
            );
        }
        assert!(
            check("agents:\n  a: {model: m, auto_run: true}\n")
                .starts_with("agents.a.auto_run: unknown key (want model, ")
        );
        assert!(
            check("models:\n  m: {provider: p, id: i, auto_run: true}\n")
                .starts_with("models.m.auto_run: unknown key (want provider, ")
        );
    }

    /// `outside_writes:` was removed: the load fails on it at the top level and in an agent, whatever its value
    /// (`ask` too — the key, not its value, is what is gone), naming what happens instead.
    #[test]
    fn outside_writes_is_retired_at_both_coordinates() {
        let gone = "`outside_writes` was removed — a write outside every root asks the user, and a run with nobody to ask refuses it; delete the key";
        for value in ["ask", "refuse", "nonsense", "[]"] {
            assert_eq!(
                check(&format!("outside_writes: {value}\n")),
                format!("outside_writes: {gone}"),
                "{value}"
            );
            assert_eq!(
                check(&format!(
                    "agents:\n  coder: {{model: m, outside_writes: {value}}}\n"
                )),
                format!("agents.coder.outside_writes: {gone}"),
                "{value}"
            );
        }
        // Elsewhere it never was a key, and it is simply not one.
        assert!(
            check("models:\n  m: {provider: p, id: i, outside_writes: ask}\n")
                .starts_with("models.m.outside_writes: unknown key (want provider, ")
        );
    }

    /// `write_roots:` is retired: the load fails on it at the top level and in an agent, whatever its value, with
    /// §7's texts (docs/design/config-allow.md); another layer does not own it, so there it is unknown.
    #[test]
    fn write_roots_is_retired_at_both_coordinates() {
        for value in ["[~/scratch, ../shared, /tmp/x]", "[]", "/tmp/x", "null"] {
            assert_eq!(
                check(&format!("write_roots: {value}\n")),
                "write_roots: `write_roots` is now `allow:` on an agent — list each directory in `agents.<name>.allow`, or pass `--allow <dir>` for one run"
            );
            assert_eq!(
                check(&format!(
                    "agents:\n  coder: {{model: m, write_roots: {value}}}\n"
                )),
                "agents.coder.write_roots: `write_roots` is now `allow:` — list each directory in `agents.coder.allow`"
            );
        }
        assert!(
            check("models:\n  m: {provider: p, id: i, write_roots: [/tmp/x]}\n")
                .starts_with("models.m.write_roots: unknown key (want provider, ")
        );
    }

    /// Every text of docs/design/config-allow.md §7, byte for byte.
    #[test]
    fn the_retired_grant_keys_name_allow() {
        for (yaml, text) in [
            (
                "write_roots: [/tmp/x]\n",
                "write_roots: `write_roots` is now `allow:` on an agent — list each directory in `agents.<name>.allow`, or pass `--allow <dir>` for one run",
            ),
            (
                "outside_writes: ask\n",
                "outside_writes: `outside_writes` was removed — a write outside every root asks the user, and a run with nobody to ask refuses it; delete the key",
            ),
            (
                "agents:\n  coder: {model: m, write_roots: [/tmp/x]}\n",
                "agents.coder.write_roots: `write_roots` is now `allow:` — list each directory in `agents.coder.allow`",
            ),
            (
                "agents:\n  coder: {model: m, outside_writes: ask}\n",
                "agents.coder.outside_writes: `outside_writes` was removed — a write outside every root asks the user, and a run with nobody to ask refuses it; delete the key",
            ),
            (
                "agents:\n  coder: {model: m, tools: {code: {auto_write: true}}}\n",
                "agents.coder.tools.code.auto_write: `auto_write` is now `allow:` — write `allow: [edit_file, write_file]` in `agents.coder`",
            ),
            (
                "agents:\n  coder: {model: m, tools: {shell: {auto_run: true}}}\n",
                "agents.coder.tools.shell.auto_run: `auto_run` is now `allow:` — write `allow: [shell]` in `agents.coder`",
            ),
            (
                "mcp_servers:\n  github: {command: gh-mcp, auto_run: true}\n",
                "mcp_servers.github.auto_run: `auto_run` is now `allow:` — write `\"github:*\"` in the `allow:` of each agent that may run its tools without asking",
            ),
            (
                "agents:\n  coder: {model: m, tools: {code: {auto_wrtie: true}}}\n",
                "agents.coder.tools.code.auto_wrtie: unknown key (want read_only)",
            ),
            (
                "agents:\n  coder: {model: m, tools: {shell: {netwrok: true}}}\n",
                "agents.coder.tools.shell.netwrok: unknown key (want sandbox, network)",
            ),
        ] {
            assert_eq!(check(yaml), text, "{yaml}");
        }
    }

    /// A retired switch is refused whatever its value — `false` too, and a non-bool: the key is what is gone.
    #[test]
    fn a_retired_key_is_refused_at_false_too() {
        for value in ["false", "true", "no", "null", "[]"] {
            assert_eq!(
                check(&format!(
                    "agents:\n  a: {{model: m, tools: {{code: {{auto_write: {value}}}}}}}\n"
                )),
                "agents.a.tools.code.auto_write: `auto_write` is now `allow:` — write `allow: [edit_file, write_file]` in `agents.a`",
                "{value}"
            );
            assert_eq!(
                check(&format!(
                    "agents:\n  a: {{model: m, tools: {{shell: {{sandbox: auto, auto_run: {value}}}}}}}\n"
                )),
                "agents.a.tools.shell.auto_run: `auto_run` is now `allow:` — write `allow: [shell]` in `agents.a`",
                "{value}"
            );
        }
        // Each switch is retired in its own set only: in the other it never was a key.
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {shell: {auto_write: false}}}\n"),
            "agents.a.tools.shell.auto_write: unknown key (want sandbox, network)"
        );
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {code: {auto_run: false}}}\n"),
            "agents.a.tools.code.auto_run: unknown key (want read_only)"
        );
    }

    /// The keys under `tools.shell` and `tools.code` are audited like any other; a set without keys (`shell:`,
    /// `code: false`) and the sets that take none are not the audit's.
    #[test]
    fn a_key_under_a_toolset_is_audited() {
        assert_eq!(
            check(
                "agents:\n  a:\n    model: m\n    tools: {shell: {sandbox: \"off\", network: true}, code: {read_only: true}}\n"
            ),
            ""
        );
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {shell: , code: false, ask: , skills: }}\n"),
            ""
        );
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {code: {read_only: true, readonly: true}}}\n"),
            "agents.a.tools.code.readonly: unknown key (want read_only)"
        );
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {shell: {sandbox: auto, sandbx: auto}}}\n"),
            "agents.a.tools.shell.sandbx: unknown key (want sandbox, network)"
        );
        // A layer's retired key is not a set's: `model` under a set is unknown, not "now a `models:` entry".
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {shell: {model: m}}}\n"),
            "agents.a.tools.shell.model: unknown key (want sandbox, network)"
        );
    }

    /// `workspace:` was replaced by `mode:` with no retirement hint: it is simply not a key.
    #[test]
    fn workspace_is_an_unknown_agent_key() {
        assert_eq!(
            check("agents:\n  a: {model: m, workspace: true}\n"),
            "agents.a.workspace: unknown key (want model, choices, system, system_file, tools, mcp_servers, mode, no_save, notify, description, context_window, effort, temperature, top_p, max_tokens, allow)"
        );
    }

    #[test]
    fn mode_takes_one_of_three_values() {
        for mode in ["chat", "agent", "bot"] {
            assert_eq!(check(&format!("agents:\n  a: {{mode: {mode}}}\n")), "");
        }
        assert_eq!(
            check("agents:\n  a: {model: m, mode: bots}\n"),
            "agents.a.mode: unknown mode (want chat, agent, bot)"
        );
        // The old boolean is not a mode either, nor is an empty value.
        assert_eq!(
            check("agents:\n  a: {mode: true}\n"),
            "agents.a.mode: unknown mode (want chat, agent, bot)"
        );
        assert_eq!(
            check("agents:\n  a: {mode: }\n"),
            "agents.a.mode: unknown mode (want chat, agent, bot)"
        );
    }

    #[test]
    fn toolset_names_are_checked_where_they_are_written() {
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {nosuchset: {}}}\n"),
            "agents.a.tools.nosuchset: unknown toolset (want shell, skills, code, ask)"
        );
        // A bot's memory set comes with the bot; it is not configurable (bot-mode.md §3.3).
        assert_eq!(
            check("agents:\n  a: {model: m, mode: bot, tools: {memory: {}}}\n"),
            "agents.a.tools.memory: unknown toolset (want shell, skills, code, ask)"
        );
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {agent: {}}}\n"),
            "agents.a.tools.agent: the `agent` toolset is now called `skills` (the word `agent` names a config layer)"
        );
        assert_eq!(
            check("agents:\n  a: {model: m, tools: {delegate: [r]}}\n"),
            "agents.a.tools.delegate: the `delegate` toolset was removed — run child agents from bash instead (see https://iota.sh/docs/builtin-toolsets)"
        );
    }
}
