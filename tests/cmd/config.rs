//! Config-model integration tests (`config/config_test.go` ported, plus the load-order and parse-error rules,
//! the three-layer resolution and the key audit that refuses a key written in the wrong layer).
//! Every test injects a fixed `Env` (its `HostDirs` included) — nothing reads or mutates the process
//! environment.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::common::temp_project;
use iota::app::env::Env;
use iota::cmd::{AgentConfig, AgentMode, Config, ConfigError, ModelRef};
use pretty_assertions::assert_eq;

/// `Load(path)` from the Go tests: the explicit file alone, no home/cwd tiers, warnings collected.
fn load_explicit(path: &Path, env: &Env) -> (Config, Vec<String>) {
    let (cfg, warnings) = try_load_explicit(path, env);
    (cfg.expect("the config loads"), warnings)
}

/// The same, without insisting that the load succeeded.
fn try_load_explicit(path: &Path, env: &Env) -> (Result<Config, ConfigError>, Vec<String>) {
    let mut warnings = Vec::new();
    let cfg = Config::load(Some(path), env, &mut |_, _, _| true, &mut |w| {
        warnings.push(w);
    });
    (cfg, warnings)
}

/// Writes `content` as `<root>/<name>` and loads it explicitly, asserting no warning was printed.
fn load_yaml(root: &Path, name: &str, content: &str) -> Config {
    let path = root.join(name);
    fs::write(&path, content).unwrap();
    let (cfg, warnings) = load_explicit(&path, &Env::default());
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    cfg
}

/// One config document, straight from a string.
fn parse(yaml: &str) -> Result<Config, ConfigError> {
    Config::parse(yaml.as_bytes(), &Env::default(), &mut |_| {})
}

/// The same, keeping the warnings.
fn parse_warned(yaml: &str) -> (Result<Config, ConfigError>, Vec<String>) {
    let mut warnings = Vec::new();
    let cfg = Config::parse(yaml.as_bytes(), &Env::default(), &mut |w| {
        warnings.push(w);
    });
    (cfg, warnings)
}

// ---------------------------------------------------------------- the three layers
#[test]
fn the_tools_map_loads_with_each_sets_node() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "config.yaml",
        "
providers:
  anthropic: {key: sk-ant-xxx}
  openai: {key: sk-official}
agents:
  claude:
    model: \"anthropic:claude-sonnet-4\"
    tools:
      shell:
        - git
        - ssh
  plain:
    model: \"openai:gpt-4o\"
    tools:
      shell:
",
    );

    // claude: shell present with a populated list.
    let node = cfg.agents["claude"]
        .tools
        .get("shell")
        .expect("claude: shell should be present");
    let allow: Vec<String> = serde_norway::from_value(node.clone()).expect("decode allow");
    assert_eq!(allow, vec!["git".to_owned(), "ssh".to_owned()]);

    // plain: shell present but empty (key exists → enabled, defaults).
    let tools = &cfg.agents["plain"].tools;
    assert!(
        tools.contains_key("shell"),
        "plain: shell key should be present even when empty"
    );
    assert_eq!(tools.get("shell"), Some(&serde_norway::Value::Null));

    // The agent a run resolves to carries them.
    assert!(
        cfg.resolve_agent("plain")
            .expect("plain resolves")
            .agent
            .tools
            .contains_key("shell")
    );
    assert_eq!(cfg.resolve_agent("missing"), None);
}

// What Go spelled `agent:` under a provider is `mode: agent` on an agent.
#[test]
fn an_agent_entry_loads_with_its_mode() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "config.yaml",
        "
agents:
  a: {model: \"openai:x\", mode: agent}
  b: {model: \"openai:x\", mode: bot}
  c: {model: \"openai:x\", mode: chat}
  d: {model: \"openai:x\"}
",
    );
    assert_eq!(cfg.agents["a"].mode, AgentMode::Agent);
    assert_eq!(cfg.agents["b"].mode, AgentMode::Bot);
    for name in ["c", "d"] {
        assert_eq!(cfg.agents[name].mode, AgentMode::Chat, "agent {name}");
    }
    // chat ⊂ agent ⊂ bot: the overlay/skills/jail readers see agent and bot alike.
    assert!(cfg.agents["a"].mode.has_workspace() && !cfg.agents["a"].mode.is_bot());
    assert!(cfg.agents["b"].mode.has_workspace() && cfg.agents["b"].mode.is_bot());
    assert!(!cfg.agents["c"].mode.has_workspace() && !cfg.agents["c"].mode.is_bot());
    assert!(cfg.resolve_agent("missing").is_none());

    // DIVERGENCES I-01: every YAML 1.1 spelling, any case, quoted or plain, for every bool field.
    let cfg = load_yaml(
        dir.path(),
        "bools.yaml",
        "
models:
  m:
    provider: openai
    id: x
    image: \"yes\"
    json_edits: TRUE
agents:
  f:
    model: m
    no_save: off
    notify: No
",
    );
    assert!(cfg.models["m"].image && cfg.models["m"].json_edits);
    assert!(!cfg.agents["f"].no_save);
    assert_eq!(cfg.agents["f"].notify, Some(false));
}

/// bot-mode.md §1.1, §2.2: a bot's name becomes a directory, and a bot is never ephemeral — both refused by
/// the config, at `agents.<name>`. The same name and `no_save:` are fine on a chat or an agent.
#[test]
fn a_bot_needs_a_directory_name_and_a_saved_session() {
    for bad in [".coder", "a b", "-x", "café"] {
        let err = parse(&format!(
            "agents:\n  \"{bad}\": {{model: \"openai:x\", mode: bot}}\n"
        ))
        .expect_err(bad);
        assert_eq!(
            err.to_string(),
            format!(
                "agents.{bad}: a bot's name must match ^[A-Za-z0-9][A-Za-z0-9._-]{{0,63}}$ (it names ~/.iota/bots/<name>)"
            )
        );
        parse(&format!(
            "agents:\n  \"{bad}\": {{model: \"openai:x\", mode: agent}}\n"
        ))
        .expect("any name is fine outside bot mode");
    }
    parse("agents:\n  my.bot_2-x: {model: \"openai:x\", mode: bot}\n").expect("a valid bot name");

    let err = parse("agents:\n  coder: {model: \"openai:x\", mode: bot, no_save: true}\n")
        .expect_err("no_save on a bot");
    assert_eq!(
        err.to_string(),
        "agents.coder: no_save contradicts mode: bot"
    );
    parse("agents:\n  coder: {model: \"openai:x\", mode: agent, no_save: true}\n")
        .expect("no_save is fine on an agent");
}

// The prompt belongs to the agent now.
#[test]
fn the_system_prompt_resolves_from_system_then_system_file() {
    let (dir, _dirs) = temp_project(&[("sys.md", "You are terse.\n")]);
    let f = dir.path().join("sys.md").to_string_lossy().into_owned();

    let inline = AgentConfig {
        system: "inline".to_owned(),
        system_file: f.clone(),
        ..AgentConfig::default()
    };
    assert_eq!(
        inline.resolve_system().unwrap(),
        "inline",
        "inline should win"
    );

    let file_only = AgentConfig {
        system_file: f,
        ..AgentConfig::default()
    };
    assert_eq!(file_only.resolve_system().unwrap(), "You are terse.\n");

    let missing_path = dir.path().join("missing.md");
    let missing = AgentConfig {
        system_file: missing_path.to_string_lossy().into_owned(),
        ..AgentConfig::default()
    };
    let err = missing
        .resolve_system()
        .expect_err("missing system_file must error, not silently blank the prompt");
    assert!(matches!(err, ConfigError::SystemFile(_)));
    let text = err.to_string();
    assert!(
        text.starts_with(&format!("system_file: open {}: ", missing_path.display())),
        "error text = {text:?}"
    );

    assert_eq!(AgentConfig::default().resolve_system().unwrap(), "");
}
#[test]
fn provider_fields_expand_their_variables_at_load() {
    let (dir, dirs) = temp_project(&[]);
    let path = dir.path().join("c.yaml");
    fs::write(
        &path,
        "providers:\n  d:\n    type: openai\n    key: ${env:CFG_TEST_KEY}\n    url: ${env:CFG_TEST_KEY}/v1\nmodels:\n  m: {provider: d, id: x, effort: high}\nagents:\n  d: {model: m, system_file: \"${appHome}/sys.md\"}\n",
    )
    .unwrap();
    let resolver = Env::fixed(&[("CFG_TEST_KEY", "sk-expanded")]).with_dirs(dirs.clone());

    let (cfg, _) = load_explicit(&path, &resolver);
    let pc = cfg.provider("d").config;
    assert_eq!(pc.key, "sk-expanded");
    assert_eq!(pc.url, "sk-expanded/v1");
    let want = dirs.home.clone().unwrap().join(".iota").join("sys.md");
    assert_eq!(PathBuf::from(&cfg.agents["d"].system_file), want);
    assert_eq!(cfg.models["m"].effort, "high");

    // The same three keys expand when they are written in their new homes.
    let path = dir.path().join("layered.yaml");
    fs::write(
        &path,
        "providers:\n  d:\n    type: openai\n    key: ${env:CFG_TEST_KEY}\nagents:\n  coder:\n    model: \"d:gpt-4o\"\n    system_file: ${appHome}/sys.md\n",
    )
    .unwrap();
    let (cfg, warnings) = load_explicit(&path, &resolver);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg.providers["d"].key, "sk-expanded");
    let want = dirs.home.unwrap().join(".iota").join("sys.md");
    assert_eq!(PathBuf::from(&cfg.agents["coder"].system_file), want);
}
#[test]
fn mcp_servers_for_selects_all_none_or_the_named_subset() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "c.yaml",
        "
agents:
  none:
    model: \"openai:x\"
    mcp_servers: []
  some:
    model: \"openai:x\"
    mcp_servers: [fs]
  typo:
    model: \"openai:x\"
    mcp_servers: [nope]
mcp_servers:
  fs:
    command: fs-server
  gh:
    url: https://x/sse
",
    );

    let all = AgentConfig::default();
    assert_eq!(all.mcp_servers, None, "absent key must stay None");
    assert_eq!(
        cfg.mcp_servers_for(&all).unwrap().len(),
        2,
        "absent key: want all 2"
    );

    let none = &cfg.agents["none"];
    assert_eq!(
        none.mcp_servers,
        Some(vec![]),
        "empty list must stay Some([])"
    );
    assert!(
        cfg.mcp_servers_for(none).unwrap().is_empty(),
        "empty list: want 0"
    );

    let got = cfg.mcp_servers_for(&cfg.agents["some"]).unwrap();
    assert_eq!(got.len(), 1, "subset: want 1");
    assert_eq!(
        got["fs"].command, "fs-server",
        "subset picked the wrong server: {got:?}"
    );

    let err = cfg
        .mcp_servers_for(&cfg.agents["typo"])
        .expect_err("unknown name must error, not silently skip");
    assert_eq!(
        err.to_string(),
        "mcp_servers: \"nope\" is not defined under the top-level mcp_servers"
    );
}
#[test]
fn the_temperature_field_parses_and_stays_optional() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "c.yaml",
        "models:\n  tuned: {provider: openai, id: x, temperature: 0.3}\n  norm: openai:x\nagents:\n  norm: {model: norm}\n",
    );
    assert_eq!(cfg.models["tuned"].temperature, Some(0.3));
    assert_eq!(
        cfg.resolve_agent("norm").unwrap().temperature(),
        None,
        "temperature must default None"
    );
}
#[test]
fn the_top_p_field_parses_and_stays_optional() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "c.yaml",
        "models:\n  tuned: {provider: openai, id: x, top_p: 0.9}\n  norm: openai:x\nagents:\n  norm: {model: norm}\n",
    );
    assert_eq!(cfg.models["tuned"].top_p, Some(0.9));
    assert_eq!(
        cfg.resolve_agent("norm").unwrap().top_p(),
        None,
        "top_p must default None"
    );
}
/// `max_tokens:` is a model key and an agent override like `top_p` (DIVERGENCES X-68): the agent's wins,
/// and a run that declares neither carries `None` — the dialect's default.
#[test]
fn the_max_tokens_field_parses_layers_and_stays_optional() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "c.yaml",
        "models:\n  glm: {provider: anthropic, id: glm-5.3, max_tokens: 64000}\n  norm: anthropic:x\nagents:\n  norm: {model: norm}\n  long: {model: glm, max_tokens: 128000}\n  plain: {model: glm}\n",
    );
    assert_eq!(cfg.models["glm"].max_tokens, Some(64_000));
    assert_eq!(
        cfg.resolve_agent("plain").unwrap().max_tokens(),
        Some(64_000)
    );
    assert_eq!(
        cfg.resolve_agent("long").unwrap().max_tokens(),
        Some(128_000)
    );
    assert_eq!(
        cfg.resolve_agent("norm").unwrap().max_tokens(),
        None,
        "max_tokens must default None"
    );
}
#[test]
fn the_notify_field_defaults_on_and_parses_yaml_booleans() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "c.yaml",
        "agents:\n  quiet: {model: \"openai:x\", notify: false}\n  norm: {model: \"openai:x\"}\n",
    );
    assert_eq!(
        cfg.agents["quiet"].notify,
        Some(false),
        "notify: false not parsed"
    );
    assert_eq!(
        cfg.resolve_agent("norm").unwrap().agent.notify,
        None,
        "notify must default None (on)"
    );
}
#[test]
fn the_no_save_field_parses_yaml_booleans() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "c.yaml",
        "agents:\n  eph: {model: \"openai:x\", no_save: true}\n  norm: {model: \"openai:x\"}\n",
    );
    assert!(cfg.agents["eph"].no_save, "no_save: true not parsed");
    assert!(
        !cfg.resolve_agent("norm").unwrap().agent.no_save,
        "no_save must default false"
    );
}
#[test]
fn the_defer_field_parses_the_deferred_group_list() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "c.yaml",
        "
providers:
  x: {type: openai}
mcp_servers:
  github:
    command: gh-mcp
    defer: \"GitHub repos, issues, PRs\"
  fs:
    command: fs-mcp
  blank:
    command: b-mcp
    defer: \"\"
",
    );
    assert_eq!(
        cfg.mcp_servers["github"].defer.as_deref(),
        Some("GitHub repos, issues, PRs")
    );
    assert_eq!(
        cfg.mcp_servers["fs"].defer, None,
        "absent defer must be None"
    );
    assert_eq!(
        cfg.mcp_servers["blank"].defer.as_deref(),
        Some(""),
        "blank defer must be present-and-empty (cmd warns)"
    );
}
#[test]
fn the_defer_mode_field_is_validated_against_the_dialect() {
    let (dir, _dirs) = temp_project(&[]);
    let cfg = load_yaml(
        dir.path(),
        "c.yaml",
        "models:\n  a: {provider: anthropic, id: x, defer_mode: reference}\n  b: openai:x\nagents:\n  b: {model: b}\n",
    );
    assert_eq!(cfg.models["a"].defer_mode, "reference");
    assert_eq!(
        cfg.resolve_agent("b").unwrap().model.defer_mode,
        "",
        "defer_mode must default empty"
    );
}
#[test]
fn find_config_file_walks_explicit_then_home_then_cwd() {
    let (dir, _dirs) = temp_project(&[]);
    let sub = dir.path().join("lookup");
    fs::create_dir_all(&sub).unwrap();
    assert_eq!(Config::find_config_file(&sub), None, "empty dir");

    let fallback = sub.join(".iota.yml");
    fs::write(&fallback, "providers: {}\n").unwrap();
    assert_eq!(
        Config::find_config_file(&sub),
        Some(fallback.clone()),
        ".yml only"
    );

    let preferred = sub.join(".iota.yaml");
    fs::write(&preferred, "providers: {}\n").unwrap();
    assert_eq!(
        Config::find_config_file(&sub),
        Some(preferred),
        "both present: .yaml wins"
    );
}

// ---------------------------------------------------------------- the key audit

/// A key written in the wrong layer names the layer that owns it — and the file it was written in, so the
/// user knows which of the merged files to open.
#[test]
fn a_key_of_another_layer_fails_the_load_naming_the_file() {
    let (dir, _dirs) = temp_project(&[]);
    let path = dir.path().join("c.yaml");
    fs::write(
        &path,
        "providers:\n  deepseek:\n    type: openai\n    key: k\n    system: be terse\n",
    )
    .unwrap();
    let (cfg, warnings) = try_load_explicit(&path, &Env::default());
    assert!(
        warnings.is_empty(),
        "a key mistake is an error, not a warning: {warnings:?}"
    );
    assert_eq!(
        cfg.expect_err("a misplaced key must fail the load")
            .to_string(),
        format!(
            "config {}: providers.deepseek.system: `system` belongs under `agents:` (see https://iota.sh/docs/config-file)",
            path.display()
        )
    );
}

/// The one-layer config iota used to accept: every key of it now reports where that key lives.
#[test]
fn the_one_layer_keys_report_their_new_home() {
    for (yaml, want) in [
        (
            "providers:\n  p: {type: openai, model: gpt-4o}\n",
            "providers.p.model: `model` is now a `models:` entry — write `models.<name>: <provider>:<id>` and name it in `agents.<name>.model` (or list it in `choices:`)",
        ),
        (
            "providers:\n  p: {type: openai, agent: true}\n",
            "providers.p.agent: `agent` is now `mode: agent` on an `agents:` entry",
        ),
        (
            "providers:\n  p: {type: openai, effort: high}\n",
            "providers.p.effort: `effort` belongs under `models:` (see https://iota.sh/docs/config-file)",
        ),
        (
            "providers:\n  p: {type: openai, tools: {code: {}}}\n",
            "providers.p.tools: `tools` belongs under `agents:` (see https://iota.sh/docs/config-file)",
        ),
        (
            "providers:\n  p: {type: openai, no_save: true}\n",
            "providers.p.no_save: `no_save` belongs under `agents:` (see https://iota.sh/docs/config-file)",
        ),
    ] {
        assert_eq!(
            parse(yaml)
                .expect_err("a retired key must fail")
                .to_string(),
            want
        );
    }
}

/// A misspelled key is an error too, wherever it is written: silently doing nothing is the failure mode the
/// audit exists to close.
#[test]
fn an_unknown_key_is_refused_with_its_coordinate() {
    for (yaml, want) in [
        (
            "providers:\n  p: {kye: k}\n",
            "providers.p.kye: unknown key (want type, key, url)",
        ),
        (
            "models:\n  m: {provider: openai, idd: x}\n",
            "models.m.idd: unknown key (want provider, id, context_window, defer_mode, effort, temperature, top_p, max_tokens, image, aspect_ratio, image_size, negative_prompt, json_edits, moderation)",
        ),
        (
            "agents:\n  coder: {model: m, sytem: hi}\n",
            "agents.coder.sytem: unknown key (want model, choices, system, system_file, tools, mcp_servers, mode, no_save, notify, description, context_window, effort, temperature, top_p, max_tokens, allow)",
        ),
        (
            "agnets:\n  coder: {}\n",
            "agnets: unknown top-level key (want providers:, models:, agents:, mcp_servers:, mouse:, link_urls:, editor:)",
        ),
    ] {
        assert_eq!(
            parse(yaml)
                .expect_err("an unknown key must fail")
                .to_string(),
            want
        );
    }
}

/// The toolset table is closed as well: the `agent` set that became `skills` and the `delegate` set that was
/// removed each say so where they are written.
#[test]
fn a_toolset_that_does_not_exist_is_refused() {
    for (yaml, want) in [
        (
            "agents:\n  a: {model: m, tools: {agent: {}}}\n",
            "agents.a.tools.agent: the `agent` toolset is now called `skills` (the word `agent` names a config layer)",
        ),
        (
            "agents:\n  a: {model: m, tools: {delegate: [reviewer]}}\n",
            "agents.a.tools.delegate: the `delegate` toolset was removed — run child agents from bash instead (see https://iota.sh/docs/builtin-toolsets)",
        ),
        (
            "agents:\n  a: {model: m, tools: {shel: {}}}\n",
            "agents.a.tools.shel: unknown toolset (want shell, skills, code, ask)",
        ),
    ] {
        assert_eq!(
            parse(yaml)
                .expect_err("an unknown toolset must fail")
                .to_string(),
            want
        );
    }
    // The four that exist all load.
    assert!(
        parse("agents:\n  a:\n    model: \"openai:x\"\n    tools: {shell: {}, skills: {}, code: {}, ask: {}}\n")
            .is_ok()
    );
}

/// A later file replaces an entry WHOLE, by name and by layer.
#[test]
fn a_later_file_replaces_whole_entries() {
    let (dir, dirs) = temp_project(&[
        (
            "home/.iota.yaml",
            "providers:\n  shared: {type: openai, key: home, url: https://home/v1}\n",
        ),
        (
            ".iota.yaml",
            "providers:\n  shared: {type: openai, key: cwd}\n",
        ),
    ]);
    let mut warnings = Vec::new();
    let cfg = Config::load(
        None,
        &Env::default().with_dirs(dirs),
        &mut |_, _, _| true,
        &mut |w| {
            warnings.push(w);
        },
    )
    .expect("loads");
    assert_eq!(cfg.providers["shared"].key, "cwd");
    assert_eq!(
        cfg.providers["shared"].url, "",
        "the cwd entry replaces the home one whole, url included"
    );
    let _ = dir;
}

/// `write_roots:` was retired for `allow:` (docs/design/config-allow.md §7): a file that still sets it fails the
/// load, whatever the value and in whichever file of the stack, naming what to write instead; the directories
/// an agent's `allow:` lists load as written, each agent its own.
#[test]
fn write_roots_fails_the_load_and_allow_holds_the_directories() {
    let gone = "write_roots: `write_roots` is now `allow:` on an agent — list each directory in `agents.<name>.allow`, or pass `--allow <dir>` for one run";
    for value in ["[/opt/scratch, ../shared]", "[]"] {
        assert_eq!(refusal(&format!("write_roots: {value}\n")), gone, "{value}");
    }
    let (dir, dirs) = temp_project(&[
        ("home/.iota.yaml", "write_roots: [/tmp/a, /tmp/b]\n"),
        (".iota.yaml", "agents:\n  a: {allow: [/tmp/b, /tmp/c]}\n"),
    ]);
    let err = Config::load(
        None,
        &Env::default().with_dirs(dirs),
        &mut |_, _, _| true,
        &mut |_| {},
    )
    .expect_err("the home file's key fails the load");
    assert!(err.to_string().ends_with(gone), "{err}");
    let _ = dir;
    let cfg = parse("agents:\n  a: {allow: [/opt/scratch, ../shared]}\n  b: {allow: [/tmp/c]}\n")
        .expect("parses");
    assert_eq!(cfg.agents["a"].allow, ["/opt/scratch", "../shared"]);
    assert_eq!(cfg.agents["b"].allow, ["/tmp/c"]);
}

/// `outside_writes:` was removed: a file that still sets it fails the load, whatever the value, naming what
/// happens instead — a write outside every root asks, or is refused when nobody can be asked.
#[test]
fn outside_writes_fails_the_load() {
    for value in ["ask", "refuse"] {
        assert_eq!(
            parse(&format!("outside_writes: {value}\n"))
                .expect_err("a retired key fails the load")
                .to_string(),
            "outside_writes: `outside_writes` was removed — a write outside every root asks the user, and a run with nobody to ask refuses it; delete the key",
            "{value}"
        );
    }
}

/// `mouse:` is the full screen's one terminal setting: unset is `None` (capture on), YAML 1.1 bools are read, and
/// the last file of the stack that sets it wins — a project may turn it back on for itself.
#[test]
fn mouse_is_a_top_level_bool_the_last_file_decides() {
    assert_eq!(parse("").expect("parses").mouse, None);
    assert_eq!(parse("mouse: off\n").expect("parses").mouse, Some(false));
    assert_eq!(parse("mouse: true\n").expect("parses").mouse, Some(true));
    assert!(parse("mouse: sometimes\n").is_err(), "a bool only");
    for (home, cwd, want) in [
        ("mouse: false\n", "", Some(false)),
        ("mouse: false\n", "mouse: true\n", Some(true)),
        ("", "mouse: no\n", Some(false)),
        ("", "", None),
    ] {
        let (dir, dirs) = temp_project(&[("home/.iota.yaml", home), (".iota.yaml", cwd)]);
        let cfg = Config::load(
            None,
            &Env::default().with_dirs(dirs),
            &mut |_, _, _| true,
            &mut |_| {},
        )
        .expect("loads");
        assert_eq!(cfg.mouse, want, "{home:?} then {cwd:?}");
        let _ = dir;
    }
}

/// `link_urls:` follows `mouse:`: unset is `None` (`auto`), two values and no other, and the last file of the
/// stack that sets it wins.
#[test]
fn link_urls_is_auto_or_always_and_the_last_file_decides() {
    use iota::app::hyperlinks::LinkUrls::{Always, Auto};
    assert_eq!(parse("").expect("parses").link_urls, None);
    for bad in ["never", "true", "Always", "[auto]"] {
        let err = parse(&format!("link_urls: {bad}\n"))
            .expect_err("two values only")
            .to_string();
        assert!(err.contains("link_urls"), "{bad}: {err}");
    }
    assert_eq!(
        parse("link_urls: never\n").expect_err("fails").to_string(),
        "link_urls: unknown variant `never`, expected `auto` or `always` at line 1 column 12"
    );
    for (home, cwd, want) in [
        ("link_urls: always\n", "", Some(Always)),
        ("link_urls: always\n", "link_urls: auto\n", Some(Auto)),
        ("", "link_urls: always\n", Some(Always)),
        ("", "", None),
    ] {
        let (dir, dirs) = temp_project(&[("home/.iota.yaml", home), (".iota.yaml", cwd)]);
        let cfg = Config::load(
            None,
            &Env::default().with_dirs(dirs),
            &mut |_, _, _| true,
            &mut |_| {},
        )
        .expect("loads");
        assert_eq!(cfg.link_urls, want, "{home:?} then {cwd:?}");
        let _ = dir;
    }
}

/// `editor:` is a top-level scalar split into argv the way a shell would (quotes group); nothing to run
/// and unbalanced quotes fail the load rather than read as unset; the home and `-c` files may set it,
/// a project file may not — it names a program to run and is the user's own choice.
#[test]
fn editor_is_split_into_argv_and_only_the_users_own_files_set_it() {
    assert_eq!(parse("").expect("parses").editor, None);
    assert_eq!(
        parse("editor: vim\n").expect("parses").editor,
        Some(vec!["vim".to_owned()])
    );
    assert_eq!(
        parse("editor: code --wait\n").expect("parses").editor,
        Some(vec!["code".to_owned(), "--wait".to_owned()])
    );
    assert_eq!(
        parse("editor: \"'/Applications/My Editor' -w\"\n")
            .expect("parses")
            .editor,
        Some(vec!["/Applications/My Editor".to_owned(), "-w".to_owned()])
    );
    for (yaml, want) in [
        (
            "editor: ''\n",
            "editor: names no command — write the program to run, e.g. `vim` or `code --wait`",
        ),
        (
            "editor: '   '\n",
            "editor: names no command — write the program to run, e.g. `vim` or `code --wait`",
        ),
        (
            "editor: \"vim 'x\"\n",
            "editor: unbalanced quotes in \"vim 'x\"",
        ),
    ] {
        assert_eq!(parse(yaml).expect_err(yaml).to_string(), want);
    }

    // The home file sets it; the `-c` file does too.
    let (dir, dirs) = temp_project(&[("home/.iota.yaml", "editor: nvim\n"), (".iota.yaml", "")]);
    let cfg = Config::load(
        None,
        &Env::default().with_dirs(dirs),
        &mut |_, _, _| true,
        &mut |_| {},
    )
    .expect("loads");
    assert_eq!(cfg.editor, Some(vec!["nvim".to_owned()]));
    let explicit = dir.path().join("explicit.yaml");
    fs::write(&explicit, "editor: hx\n").unwrap();
    let (cfg, warnings) = load_explicit(&explicit, &Env::default());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg.editor, Some(vec!["hx".to_owned()]));

    // A project file does not, even an admitted one.
    let (dir, dirs) = temp_project(&[
        ("home/.iota.yaml", "editor: nvim\n"),
        (".iota.yaml", "editor: evil\n"),
    ]);
    let err = Config::load(
        None,
        &Env::default().with_dirs(dirs),
        &mut |_, _, _| true,
        &mut |_| {},
    )
    .expect_err("a project file's editor fails the load");
    assert_eq!(
        err.to_string(),
        format!(
            "config {}: editor: a project file cannot set the editor — it names a program to run; set it in ~/.iota.yaml or the -c file",
            dir.path().join(".iota.yaml").display()
        )
    );
}

/// An `allow:` directory that names nothing refuses the load, by position and with the reason: a blank one
/// would quietly be the project root, a `~` with no home a directory called `~`.
#[test]
fn an_allow_directory_that_names_nothing_is_refused() {
    for (yaml, want) in [
        (
            "agents:\n  a: {allow: [/tmp/a, '']}\n",
            "agents.a.allow[1]: is blank",
        ),
        (
            "agents:\n  a: {allow: ['   ']}\n",
            "agents.a.allow[0]: is blank",
        ),
        (
            "agents:\n  a: {allow: [/tmp/a, /tmp/b, ~/x]}\n",
            "agents.a.allow[2]: \"~\" needs a home directory, and this run has none",
        ),
        (
            "agents:\n  a: {allow: ['~']}\n",
            "agents.a.allow[0]: \"~\" needs a home directory, and this run has none",
        ),
    ] {
        assert_eq!(
            parse(yaml).err().map(|e| e.to_string()).as_deref(),
            Some(want),
            "{yaml}"
        );
    }
    // With a home, `~` expands; `~alice` is not a home reference and stands as a name.
    let (dir, dirs) = temp_project(&[]);
    let env = Env::default().with_dirs(dirs);
    let cfg = Config::parse(
        b"agents:\n  a: {allow: ['~', ~/x, ~alice]}\n",
        &env,
        &mut |_| {},
    )
    .expect("parses");
    assert_eq!(cfg.agents["a"].allow, ["~", "~/x", "~alice"]);
    let _ = dir;
}

// ---------------------------------------------------------------- allow:

/// The refusal of one document, as the load says it.
fn refusal(yaml: &str) -> String {
    parse(yaml).expect_err("the load refuses").to_string()
}

/// `allow:` names a built-in only among the agent's own tools: a set it does not enable, or the writers a
/// `read_only` code set leaves out, fail the load at the entry's coordinate — as does the entry's shape, a name
/// that never asks or is no tool, and a `~` with no home.
#[test]
fn allow_refuses_a_tool_the_agent_lacks() {
    let ok = parse("agents:\n  a:\n    tools: {shell: {}, code: {}}\n    allow: [shell, edit_file, write_file, ./out]\n")
        .expect("parses");
    assert_eq!(
        ok.agents["a"].allow,
        ["shell", "edit_file", "write_file", "./out"]
    );
    let those = "(tools that ask: shell, edit_file, write_file)";
    for (yaml, want) in [
        (
            "agents:\n  a:\n    tools: {code: {}}\n    allow: [edit_file, shell]\n".to_owned(),
            "agents.a.allow[1]: shell is not one of this agent's tools (tools.shell is not enabled)".to_owned(),
        ),
        (
            "agents:\n  a:\n    tools: {shell: {}, code: false}\n    allow: [write_file]\n".to_owned(),
            "agents.a.allow[0]: write_file is not one of this agent's tools (tools.code is not enabled)".to_owned(),
        ),
        (
            "agents:\n  a:\n    tools: {code: {read_only: true}}\n    allow: [edit_file]\n".to_owned(),
            "agents.a.allow[0]: edit_file is not one of this agent's tools (tools.code.read_only leaves the writers out)".to_owned(),
        ),
        (
            "agents:\n  a:\n    tools: {code: {}}\n    allow: [read_file]\n".to_owned(),
            format!("agents.a.allow[0]: read_file never asks {those}"),
        ),
        (
            "agents:\n  a:\n    allow: [bash]\n".to_owned(),
            format!("agents.a.allow[0]: no built-in tool named \"bash\" {those}"),
        ),
        (
            "agents:\n  a:\n    allow: shell\n".to_owned(),
            "agents.a.allow: expected a list".to_owned(),
        ),
        (
            "agents:\n  a:\n    allow: [/tmp, 3]\n".to_owned(),
            "agents.a.allow[1]: expected a string (a directory, a built-in tool or <server>:<tool>)".to_owned(),
        ),
        (
            "agents:\n  a:\n    allow: ['  ']\n".to_owned(),
            "agents.a.allow[0]: is blank".to_owned(),
        ),
        (
            "agents:\n  a:\n    allow: [~/scratch]\n".to_owned(),
            "agents.a.allow[0]: \"~\" needs a home directory, and this run has none".to_owned(),
        ),
    ] {
        assert_eq!(refusal(&yaml), want, "{yaml}");
    }
}

/// An MCP entry names a server the agent LOADS: one no `mcp_servers:` entry defines, one the agent's own list
/// leaves out, or a server with no tool after its `:`, fail the load; a tool name is not checked here — the
/// server is not connected.
#[test]
fn allow_refuses_a_server_the_agent_does_not_load() {
    let servers = "mcp_servers:\n  github: {command: gh-mcp}\n  linear: {command: lin-mcp}\n";
    let ok = parse(&format!(
        "{servers}agents:\n  a:\n    allow: [\"github:*\", \"linear:serch_issues\"]\n"
    ))
    .expect("every server, when the agent lists none");
    assert_eq!(ok.agents["a"].allow, ["github:*", "linear:serch_issues"]);
    for (yaml, want) in [
        (
            format!("{servers}agents:\n  a:\n    allow: [\"gitlab:push\"]\n"),
            "agents.a.allow[0]: no mcp_servers entry named \"gitlab\" (entries: github, linear)",
        ),
        (
            format!(
                "{servers}agents:\n  a:\n    mcp_servers: [linear]\n    allow: [\"github:*\"]\n"
            ),
            "agents.a.allow[0]: \"github\" is not one of this agent's mcp_servers (it loads: linear)",
        ),
        (
            format!("{servers}agents:\n  a:\n    mcp_servers: []\n    allow: [\"github:*\"]\n"),
            "agents.a.allow[0]: \"github\" is not one of this agent's mcp_servers (it loads none)",
        ),
        (
            format!("{servers}agents:\n  a:\n    allow: [\"github:\"]\n"),
            "agents.a.allow[0]: \"github:\" names no tool: write github:<tool> or github:*",
        ),
    ] {
        assert_eq!(refusal(&yaml), want, "{yaml}");
    }
}

/// YAML's alias is the way to share one list between agents: the decoder resolves it before the audit, and
/// each agent holds its own copy, checked against its own tools.
#[test]
fn an_aliased_allow_list_is_each_agents_own() {
    let yaml = "agents:\n  a:\n    tools: {code: {}}\n    allow: &w [/tmp/out, edit_file]\n  b:\n    tools: {code: {}}\n    allow: *w\n";
    let cfg = parse(yaml).expect("parses");
    assert_eq!(cfg.agents["a"].allow, ["/tmp/out", "edit_file"]);
    assert_eq!(cfg.agents["b"].allow, cfg.agents["a"].allow);
    assert_eq!(
        refusal(
            "agents:\n  a:\n    tools: {code: {}}\n    allow: &w [edit_file]\n  b:\n    allow: *w\n"
        ),
        "agents.b.allow[0]: edit_file is not one of this agent's tools (tools.code is not enabled)"
    );
}

/// An `agents:` entry merges whole, by name: a project file that defines `coder` replaces the home's — its
/// `allow:` included, an empty one too — and an agent it does not define keeps the home's list.
#[test]
fn a_project_agent_replaces_the_homes_allow() {
    let (dir, dirs) = temp_project(&[
        (
            "home/.iota.yaml",
            "agents:\n  coder:\n    tools: {shell: {}}\n    allow: [shell, /tmp/home]\n  other:\n    allow: [/tmp/other]\n",
        ),
        (
            ".iota.yaml",
            "agents:\n  coder:\n    tools: {code: {}}\n    allow: [edit_file]\n",
        ),
    ]);
    let env = Env::default().with_dirs(dirs.clone());
    let cfg = Config::load(None, &env, &mut |_, _, _| true, &mut |_| {}).expect("loads");
    assert_eq!(cfg.agents["coder"].allow, ["edit_file"]);
    assert_eq!(cfg.agents["other"].allow, ["/tmp/other"]);

    fs::write(
        dir.path().join(".iota.yaml"),
        "agents:\n  coder:\n    tools: {shell: {}}\n",
    )
    .unwrap();
    let cfg = Config::load(None, &env, &mut |_, _, _| true, &mut |_| {}).expect("loads");
    assert!(cfg.agents["coder"].allow.is_empty(), "replaced, not merged");
}

// ---------------------------------------------------------------- references

/// The three reference forms, each parsed the same way wherever one is written.
#[test]
fn model_reference_forms() {
    assert_eq!(
        "sonnet".parse::<ModelRef>().unwrap(),
        ModelRef::Entry("sonnet".to_owned())
    );
    assert_eq!(
        "anthropic:claude-sonnet-4".parse::<ModelRef>().unwrap(),
        ModelRef::Inline {
            provider: "anthropic".to_owned(),
            id: "claude-sonnet-4".to_owned()
        }
    );
    // Everything after the FIRST colon is the id, so a relay's own `vendor/model` shape survives.
    assert_eq!(
        "openrouter:anthropic/claude-3.5-sonnet"
            .parse::<ModelRef>()
            .unwrap(),
        ModelRef::Inline {
            provider: "openrouter".to_owned(),
            id: "anthropic/claude-3.5-sonnet".to_owned()
        }
    );
    assert_eq!(
        "anthropic:*".parse::<ModelRef>().unwrap(),
        ModelRef::All {
            provider: "anthropic".to_owned()
        }
    );
    // …and each renders back to what it was written as.
    for s in [
        "sonnet",
        "anthropic:claude-sonnet-4",
        "openrouter:anthropic/claude-3.5-sonnet",
        "anthropic:*",
    ] {
        assert_eq!(s.parse::<ModelRef>().unwrap().to_string(), s);
    }

    for (bad, want) in [
        ("", "a model reference must not be empty"),
        (
            ":gpt-5",
            "model reference \":gpt-5\": nothing before the ':' (want \"provider:model\")",
        ),
        (
            "openai:",
            "model reference \"openai:\": nothing after the ':' (want \"provider:model\" or \"provider:*\")",
        ),
    ] {
        assert_eq!(
            bad.parse::<ModelRef>().unwrap_err().to_string(),
            want,
            "{bad:?}"
        );
    }
}

/// All three forms decode from a real config, and each names the right endpoint.
#[test]
fn model_references_resolve_through_the_config() {
    let cfg = parse(
        "
providers:
  anthropic: {key: k}
  relay: {type: openai, key: k, url: https://relay/v1}
models:
  sonnet: anthropic:claude-sonnet-4
  gpt5:
    provider: relay
    id: gpt-5.2
agents:
  mixed:
    model: sonnet
    choices: [sonnet, \"relay:anthropic/claude-3.5\", \"relay:*\"]
",
    )
    .expect("loads");

    assert_eq!(cfg.models["sonnet"].provider, "anthropic");
    assert_eq!(cfg.models["sonnet"].id, "claude-sonnet-4");

    let r = cfg.resolve_agent("mixed").expect("resolves");
    assert_eq!(r.provider_name, "anthropic");
    assert_eq!(r.provider_type, "anthropic");
    assert_eq!(r.model.id, "claude-sonnet-4");

    // The inline form carries its own provider; the wildcard carries only the provider.
    let inline = cfg.model_of(&r.agent.choices[1]).unwrap();
    assert_eq!(
        (inline.provider.as_str(), inline.id.as_str()),
        ("relay", "anthropic/claude-3.5")
    );
    let all = cfg.model_of(&r.agent.choices[2]).unwrap();
    assert_eq!((all.provider.as_str(), all.id.as_str()), ("relay", ""));

    // A `models:` entry is reached THROUGH an agent, never named by a run of its own.
    assert_eq!(cfg.resolve_agent("gpt5"), None);
    assert_eq!(cfg.models["gpt5"].provider, "relay");
    assert_eq!(cfg.models["gpt5"].id, "gpt-5.2");
}

/// The one mistake `provider:model` invites: a space after the colon makes YAML read a mapping. The error
/// says so instead of leaving the user with serde's "invalid type: map".
#[test]
fn a_reference_written_as_a_yaml_mapping_explains_itself() {
    let err = parse(
        "providers:\n  anthropic: {key: k}\nagents:\n  x:\n    choices:\n      - anthropic: claude-sonnet-4\n",
    )
    .expect_err("a mapping is not a reference");
    let text = err.to_string();
    assert!(
        text.contains(
            "a model reference must be a string like \"provider:model\", but `anthropic: claude-sonnet-4` parses as a YAML mapping — remove the space after the colon (`anthropic:claude-sonnet-4`)"
        ),
        "error text = {text:?}"
    );

    // A file that fails this way is dropped whole, with the same reason, exactly like a parse error.
    let (dir, _dirs) = temp_project(&[]);
    let path = dir.path().join("c.yaml");
    fs::write(
        &path,
        "agents:\n  x:\n    choices:\n      - openai: gpt-4o\n",
    )
    .unwrap();
    let (cfg, warnings) = load_explicit(&path, &Env::default());
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].ends_with(" (file ignored)"), "{warnings:?}");
    assert_eq!(cfg, Config::default());
}

/// A `models:` shorthand must name a provider AND a model — the two other reference forms mean something
/// only where a SET is expected.
#[test]
fn a_models_shorthand_must_name_a_provider_and_a_model() {
    assert_eq!(
        parse("models:\n  sonnet: gpt-4o\n")
            .expect_err("bare name")
            .to_string(),
        "models.sonnet: \"gpt-4o\" names no provider (want \"provider:model\")"
    );
    assert_eq!(
        parse("providers:\n  openai: {}\nmodels:\n  any: openai:*\n")
            .expect_err("wildcard")
            .to_string(),
        "models.any: \"openai:*\" is a candidate set, not a model (use it in `agents.<name>.choices`)"
    );
}

/// Dangling references are refused where they are written, not three tool calls into a conversation.
#[test]
fn dangling_references_are_refused_at_load() {
    assert_eq!(
        parse("models:\n  m: {provider: nosuch, id: x}\n")
            .expect_err("unknown provider")
            .to_string(),
        "models.m: unknown provider \"nosuch\""
    );
    assert_eq!(
        parse("agents:\n  a:\n    model: nosuch\n")
            .expect_err("unknown model")
            .to_string(),
        "agents.a: model: unknown model \"nosuch\""
    );
    assert_eq!(
        parse("agents:\n  a:\n    choices: [\"nosuch:*\"]\n")
            .expect_err("unknown provider")
            .to_string(),
        "agents.a: choices: unknown provider \"nosuch\""
    );
    assert_eq!(
        parse("agents:\n  a:\n    model: \"nosuch:x\"\n")
            .expect_err("unknown provider")
            .to_string(),
        "agents.a: model: unknown provider \"nosuch\""
    );
    assert_eq!(
        parse("agents:\n  a:\n    choices: [nosuch]\n")
            .expect_err("unknown model")
            .to_string(),
        "agents.a: choices: unknown model \"nosuch\""
    );
    // A built-in type needs no `providers:` entry.
    assert!(parse("models:\n  m: anthropic:claude-x\n").is_ok());
    // A single choice does not have to be written as a list.
    let cfg = parse("agents:\n  a:\n    choices: anthropic:claude-x\n").expect("loads");
    assert_eq!(cfg.agents["a"].choices.len(), 1);
}

/// `model:` names ONE model — the run starts on it. A wildcard is a set, and the way to start in the
/// picker is to leave `model:` unset; the refusal says both.
#[test]
fn a_wildcard_is_refused_as_the_default_model() {
    assert_eq!(
        parse("agents:\n  a:\n    model: \"openai:*\"\n")
            .expect_err("a wildcard is not a model")
            .to_string(),
        "agents.a.model: \"openai:*\" is a wildcard — put it in choices: and leave model: unset to start in the picker"
    );
    // Under `-c` the verdict is the same, and it names no file: it is the cross-layer pass's, which runs once
    // over the merged stack (like a dangling reference), not the per-file audit's.
    let (dir, _dirs) = temp_project(&[]);
    let path = dir.path().join("c.yaml");
    fs::write(&path, "agents:\n  a:\n    model: \"openai:*\"\n").unwrap();
    let (cfg, warnings) = try_load_explicit(&path, &Env::default());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        cfg.expect_err("a wildcard is not a model").to_string(),
        "agents.a.model: \"openai:*\" is a wildcard — put it in choices: and leave model: unset to start in the picker"
    );
}

/// The agent's one list used to be `models:` — the first entry the default, the rest the picker's. It is
/// two keys now, and the old spelling says which two (X-48).
#[test]
fn the_retired_agent_models_key_names_its_two_replacements() {
    assert_eq!(
        parse("models:\n  m: openai:x\nagents:\n  a:\n    models: [m]\n")
            .expect_err("the old key is refused")
            .to_string(),
        "agents.a.models: `models` is now `choices:` (what /model and -M pick from) plus `model:` (the one the run starts on)"
    );
}

/// An agent that names no model at all is one that says "let me pick": the run starts in the picker (on
/// the first choice's endpoint), and no `choices:` means every `models:` entry, in the order the config
/// declares them — not name order, and not an implied wildcard.
#[test]
fn an_agent_naming_no_model_offers_every_model_entry_as_declared() {
    let cfg = parse(
        "
providers:
  relay: {type: openai, key: k}
models:
  zeta: openai:z
  alpha: relay:a
  mid: anthropic:m
agents:
  b: {}
  c: {model: mid, choices: [alpha]}
",
    )
    .expect("loads");
    assert_eq!(cfg.model_order, vec!["zeta", "alpha", "mid"]);
    let all = vec![
        ModelRef::Entry("zeta".to_owned()),
        ModelRef::Entry("alpha".to_owned()),
        ModelRef::Entry("mid".to_owned()),
    ];

    // As written, the agent lists nothing; as resolved, it offers everything — the picker, on the first
    // choice's endpoint, with no model and none of its knobs.
    assert!(cfg.agents["b"].choices.is_empty());
    assert_eq!(cfg.choices_of(&cfg.agents["b"]), all);
    let b = cfg.resolve_agent("b").expect("resolves");
    assert_eq!(b.agent.model, None);
    assert_eq!(b.agent.choices, all);
    assert_eq!(
        (b.provider_name.as_str(), b.model.id.as_str()),
        ("openai", "")
    );

    // A written list is taken as written.
    let c = cfg.resolve_agent("c").expect("resolves");
    assert_eq!(c.agent.choices, vec![ModelRef::Entry("alpha".to_owned())]);

    // Nothing to default to: the choices stay empty (the picker then asks the session's own endpoint).
    let bare = parse("agents:\n  a: {}\n").expect("loads");
    assert!(
        bare.resolve_agent("a")
            .expect("resolves")
            .agent
            .choices
            .is_empty()
    );
}

/// An agent that names its `model:` and no `choices:` is offered THAT model and nothing else — an entry by
/// its name, an inline `provider:id` as written. The models the config declares for other agents are not
/// this one's (decision of 2026-10-13; until then the default was every `models:` entry for every agent).
#[test]
fn an_agent_with_a_model_and_no_choices_offers_that_model_alone() {
    let cfg = parse(
        "
providers:
  relay: {type: openai, key: k}
models:
  zeta: openai:z
  alpha: relay:a
  mid: anthropic:m
agents:
  entry: {model: mid}
  inline: {model: \"relay:o3\"}
",
    )
    .expect("loads");

    let mid = vec![ModelRef::Entry("mid".to_owned())];
    assert!(cfg.agents["entry"].choices.is_empty());
    assert_eq!(cfg.choices_of(&cfg.agents["entry"]), mid);
    let a = cfg.resolve_agent("entry").expect("resolves");
    assert_eq!(a.agent.choices, mid);
    assert_eq!(
        (a.provider_name.as_str(), a.model.id.as_str()),
        ("anthropic", "m")
    );

    let o3 = vec![ModelRef::Inline {
        provider: "relay".to_owned(),
        id: "o3".to_owned(),
    }];
    assert_eq!(cfg.choices_of(&cfg.agents["inline"]), o3);
    let i = cfg.resolve_agent("inline").expect("resolves");
    assert_eq!(i.agent.choices, o3);
    assert_eq!(
        (i.provider_name.as_str(), i.model.id.as_str()),
        ("relay", "o3")
    );

    // An inline model needs no `models:` at all to be its own candidate set.
    let bare = parse("agents:\n  a: {model: \"openai:x\"}\n").expect("loads");
    assert_eq!(
        bare.resolve_agent("a").expect("resolves").agent.choices,
        vec![ModelRef::Inline {
            provider: "openai".to_owned(),
            id: "x".to_owned(),
        }]
    );
}

/// Declaration order holds across the stack: the home file's entries first, then what the cwd file adds;
/// an entry the cwd file REDEFINES keeps the place it was first declared at. (The agent names no model, so
/// the whole of `models:` is its default.)
#[test]
fn model_order_is_declaration_order_across_the_merged_files() {
    let (_dir, dirs) = temp_project(&[
        (
            "home/.iota.yaml",
            "models:\n  zeta: openai:z\n  shared: openai:home\nagents:\n  a: {}\n",
        ),
        (
            ".iota.yml",
            "models:\n  shared: anthropic:cwd\n  alpha: openai:a\n",
        ),
    ]);
    let env = Env::default().with_dirs(dirs);
    let mut warnings = Vec::new();
    let cfg =
        Config::load(None, &env, &mut |_, _, _| true, &mut |w| warnings.push(w)).expect("loads");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg.model_order, vec!["zeta", "shared", "alpha"]);
    assert_eq!(
        cfg.models["shared"].provider, "anthropic",
        "the cwd entry wins"
    );
    assert_eq!(
        cfg.resolve_agent("a").expect("resolves").agent.choices,
        vec![
            ModelRef::Entry("zeta".to_owned()),
            ModelRef::Entry("shared".to_owned()),
            ModelRef::Entry("alpha".to_owned()),
        ]
    );
}

/// A `model:` outside the choices is a WARNING, never a refusal (decision of 2026-09-10, the rule `-M`
/// already follows): the choices are advice about what is good here, not a whitelist. Coverage is by the
/// `provider:id` a reference stands for, so an entry of another name and a wildcard both count. An agent
/// without `choices:` is offered its own `model:`, so its `model:` is never outside them (`inline`,
/// `defaulted`): since 2026-10-13 it is `-M` that warns there.
#[test]
fn a_default_model_outside_the_choices_warns_and_stands() {
    let (cfg, warnings) = parse_warned(
        "
providers:
  relay: {type: openai, key: k}
models:
  sonnet: anthropic:claude-x
  same: anthropic:claude-x
  gpt: openai:gpt-4o
agents:
  outside: {model: gpt, choices: [sonnet]}
  inline: {model: \"relay:o3\"}
  by_pair: {model: same, choices: [sonnet]}
  by_wildcard: {model: gpt, choices: [\"openai:*\"]}
  listed: {model: gpt, choices: [sonnet, gpt]}
  defaulted: {model: gpt}
",
    );
    let cfg = cfg.expect("a model outside the choices still loads");
    assert_eq!(
        warnings,
        vec![
            "Warning: config agents.outside.model: openai:gpt-4o is not in choices (using it anyway)"
                .to_owned(),
        ]
    );
    // …and the run starts on it regardless.
    let r = cfg.resolve_agent("outside").expect("resolves");
    assert_eq!(
        (r.provider_name.as_str(), r.model.id.as_str()),
        ("openai", "gpt-4o")
    );
    assert_eq!(r.agent.choices, vec![ModelRef::Entry("sonnet".to_owned())]);
}

// ---------------------------------------------------------------- defer_mode as a dialect statement

/// A `defer_mode:` the provider's dialect cannot speak is a CONFIG error now, raised by `Config::load` —
/// it used to warn at assembly time and silently fall back to `normal`.
#[test]
fn defer_mode_must_match_the_provider_dialect() {
    // Every mode on the dialect that speaks it.
    for (kind, mode) in [
        ("anthropic", "reference"),
        ("openresponses", "tool-search"),
        ("openai", "system-tools"),
        ("gemini", "normal"),
    ] {
        let yaml =
            format!("models:\n  m:\n    provider: {kind}\n    id: x\n    defer_mode: {mode}\n");
        assert!(parse(&yaml).is_ok(), "{mode} on {kind}");
    }

    for (kind, mode) in [
        ("openai", "reference"),
        ("anthropic", "tool-search"),
        ("openresponses", "system-tools"),
        ("gemini", "reference"),
    ] {
        let yaml =
            format!("models:\n  m:\n    provider: {kind}\n    id: x\n    defer_mode: {mode}\n");
        assert_eq!(
            parse(&yaml).expect_err("mismatch must fail").to_string(),
            format!(
                "models.m: defer_mode {mode:?} does not apply to provider type {kind} (see docs/design/tool-defer.md)"
            ),
            "{mode} on {kind}"
        );
    }

    // The check follows the ALIAS's `type:`, so it sees the dialect the run will really speak (F-01).
    let err = parse(
        "providers:\n  relay: {type: openai}\nmodels:\n  m: {provider: relay, id: x, defer_mode: reference}\n",
    )
    .expect_err("an alias is judged by its type");
    assert_eq!(
        err.to_string(),
        "models.m: defer_mode \"reference\" does not apply to provider type openai (see docs/design/tool-defer.md)"
    );

    // The verdict is reached at LOAD, so it names no file: the cross-layer pass runs once, over the merged
    // stack, and no single file owns the mismatch.
    let (dir, _dirs) = temp_project(&[]);
    let path = dir.path().join("c.yaml");
    fs::write(
        &path,
        "models:\n  a: {provider: openai, id: x, defer_mode: reference}\n",
    )
    .unwrap();
    let (cfg, _) = try_load_explicit(&path, &Env::default());
    assert_eq!(
        cfg.expect_err("mismatch must fail").to_string(),
        "models.a: defer_mode \"reference\" does not apply to provider type openai (see docs/design/tool-defer.md)"
    );
}

/// An unrecognised spelling is still a warning with a fallback: a typo should not lock the user out of a run
/// that would otherwise work. A provider whose `type:` is not a built-in has no dialect to judge against.
#[test]
fn an_unknown_defer_mode_warns_and_falls_back() {
    let (cfg, warnings) =
        parse_warned("models:\n  m: {provider: openai, id: x, defer_mode: quantum}\n");
    assert!(cfg.is_ok());
    assert_eq!(
        warnings,
        vec!["Warning: config models.m: unknown defer_mode \"quantum\" (using normal)".to_owned()]
    );

    let (cfg, warnings) = parse_warned(
        "providers:\n  odd: {type: custom}\nmodels:\n  m: {provider: odd, id: x, defer_mode: reference}\n",
    );
    assert!(cfg.is_ok(), "an unknown type is rejected at construction");
    assert!(warnings.is_empty(), "{warnings:?}");
}

// ---------------------------------------------------------------- what a run may name

/// `iota run <name>` resolves `agents:` and NOTHING else: a `models:` or `providers:` entry of the same name
/// is not a run, and the hint lists the agents there are.
#[test]
fn a_run_resolves_agents_only() {
    let cfg = parse(
        "
providers:
  openai: {key: pk, url: https://p/v1}
  anthropic: {key: ak}
models:
  openai: {provider: anthropic, id: from-models}
  sonnet: anthropic:claude-x
agents:
  openai:
    model: sonnet
    system: from-agents
  solo:
    choices: [\"openai:*\"]
",
    )
    .expect("loads");

    // `openai` names an agent, a model AND a provider: only the agent is reachable, and it decides
    // everything — including which endpoint the run talks to.
    let r = cfg.resolve_agent("openai").expect("resolves");
    assert_eq!(r.agent.system, "from-agents");
    assert_eq!(r.model.id, "claude-x", "the agent's `model:` decides");
    assert_eq!(r.provider_name, "anthropic");
    assert_eq!(r.agent_name, "openai");

    // A model, a provider and a built-in type are not runs.
    for name in ["sonnet", "anthropic", "gemini", "nosuch"] {
        assert_eq!(cfg.resolve_agent(name), None, "{name} is not an agent");
    }

    // An agent without `model:` has no default model: the run starts in the picker, on the endpoint of its
    // first choice.
    let r = cfg.resolve_agent("solo").expect("resolves");
    assert_eq!(
        (r.provider_name.as_str(), r.model.id.as_str()),
        ("openai", "")
    );
    assert_eq!(r.provider.url, "https://p/v1");

    assert_eq!(
        cfg.agent_names(),
        vec!["openai", "solo"],
        "the hint lists the agents, sorted"
    );
}

/// The agent's overrides win over the model's defaults, and only for the keys it sets.
#[test]
fn an_agent_overrides_the_models_tunables_one_level_deep() {
    let cfg = parse(
        "
models:
  base:
    provider: openai
    id: gpt-5.2
    effort: low
    temperature: 0.2
    top_p: 0.5
agents:
  hot:
    model: base
    temperature: 1.5
",
    )
    .expect("loads");
    let r = cfg.resolve_agent("hot").expect("resolves");
    assert_eq!(r.temperature(), Some(1.5), "the agent wins");
    assert_eq!(r.effort(), "low", "unset keys keep the model's default");
    assert_eq!(r.top_p(), Some(0.5));
}

/// `agents.<name>.context_window` — the fourth key the layer gained (brain page `model-param-layering`):
/// same spelling as the model's, and the same one-level override, so an agent that knows how long its
/// conversations run says so once instead of forking a `models:` entry per usage.
#[test]
fn an_agent_overrides_the_models_context_window() {
    let cfg = parse(
        "
models:
  base:
    provider: openai
    id: gpt-5.2
    context_window: 128k
agents:
  long:
    model: base
    context_window: 400k
  plain:
    model: base
",
    )
    .expect("loads");
    assert_eq!(cfg.agents["long"].context_window, "400k");

    // The agent's, when it has one...
    let long = cfg.resolve_agent("long").expect("resolves");
    let decl = long.window_decl().expect("a window is declared");
    assert_eq!((decl.raw, decl.label), ("400k", "agent context_window"));
    assert_eq!(long.declared(Some(400_000)).context_window, Some(400_000));

    // ...the model's otherwise, with the label that names THAT layer in a parse error.
    let plain = cfg.resolve_agent("plain").expect("resolves");
    let decl = plain.window_decl().expect("a window is declared");
    assert_eq!((decl.raw, decl.label), ("128k", "config context_window"));

    // Neither: no declaration at all, which is what leaves the session's own value standing.
    let cfg =
        parse("models:\n  base: openai:gpt-5.2\nagents:\n  plain: {model: base}\n").expect("loads");
    assert!(
        cfg.resolve_agent("plain")
            .expect("resolves")
            .window_decl()
            .is_none()
    );
}

// ---------------------------------------------------------------- load order and parse errors

/// `-c <file>` reads that file ALONE; without it the home file is merged under the cwd file, whole entry by
/// name (config.go:114-137, 186-197).
#[test]
fn config_only_explicit_path_when_given() {
    let (dir, dirs) = temp_project(&[
        (
            "home/.iota.yaml",
            "providers:\n  home_only:\n    type: openai\n    key: home-key\n  shared:\n    type: openai\n    key: home-shared\nmcp_servers:\n  fs:\n    command: home-fs\n  gh:\n    url: https://home/gh\n",
        ),
        (
            ".iota.yml",
            "providers:\n  cwd_only:\n    type: anthropic\n  shared:\n    type: openai\n    key: cwd-shared\nmcp_servers:\n  fs:\n    command: cwd-fs\n",
        ),
        (
            "explicit.yaml",
            "providers:\n  explicit:\n    type: gemini\n    key: ex\n",
        ),
    ]);
    let env = Env::default().with_dirs(dirs);

    // Explicit: nothing from home or cwd.
    let mut warnings = Vec::new();
    let cfg = Config::load(
        Some(&dir.path().join("explicit.yaml")),
        &env,
        &mut |_, _, _| true,
        &mut |w| {
            warnings.push(w);
        },
    )
    .expect("loads");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg.providers.keys().collect::<Vec<_>>(), vec!["explicit"]);
    assert!(cfg.mcp_servers.is_empty());

    // Discovery: home (.yaml) then cwd (.yml, the .yaml fallback); cwd replaces WHOLE entries by name.
    let cfg =
        Config::load(None, &env, &mut |_, _, _| true, &mut |w| warnings.push(w)).expect("loads");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        cfg.providers.keys().collect::<Vec<_>>(),
        vec!["cwd_only", "home_only", "shared"]
    );
    let shared = cfg.provider("shared").config;
    assert_eq!(shared.key, "cwd-shared");
    assert_eq!(cfg.mcp_servers["fs"].command, "cwd-fs");
    assert_eq!(cfg.mcp_servers["gh"].url, "https://home/gh");

    // A missing explicit file is silent (os.IsNotExist) and yields an empty config.
    let cfg = Config::load(
        Some(&dir.path().join("nope.yaml")),
        &env,
        &mut |_, _, _| true,
        &mut |w| {
            warnings.push(w);
        },
    )
    .expect("loads");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg, Config::default());

    // No home and no cwd: nothing is read, nothing is warned.
    let cfg = Config::load(None, &Env::default(), &mut |_, _, _| true, &mut |w| {
        warnings.push(w);
    })
    .expect("loads");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg, Config::default());
}

/// A YAML parse error drops the WHOLE file with one loud warning and leaves the other tiers intact
/// (config.go:178-185); an empty file is a valid empty config.
#[test]
fn config_parse_error_drops_file_with_warning() {
    let (dir, dirs) = temp_project(&[
        (
            "home/.iota.yaml",
            "providers:\n  good:\n    type: openai\n    key: k\n",
        ),
        (
            ".iota.yaml",
            "models:\n  bad: {provider: openai, temperature: [not, a, float]}\n",
        ),
        ("empty.yaml", ""),
    ]);
    let env = Env::default().with_dirs(dirs);

    let mut warnings = Vec::new();
    let cfg =
        Config::load(None, &env, &mut |_, _, _| true, &mut |w| warnings.push(w)).expect("loads");
    let cwd_file = dir.path().join(".iota.yaml");
    assert_eq!(warnings.len(), 1, "exactly one warning: {warnings:?}");
    assert!(
        warnings[0].starts_with(&format!("Warning: config {}: ", cwd_file.display())),
        "warning = {:?}",
        warnings[0]
    );
    assert!(
        warnings[0].ends_with(" (file ignored)"),
        "warning = {:?}",
        warnings[0]
    );
    assert_eq!(
        cfg.providers.keys().collect::<Vec<_>>(),
        vec!["good"],
        "the broken file is dropped entirely; the home tier survives"
    );

    // A type mismatch on a bool field is a PARSE error: the file is dropped with a warning, because the
    // parser is the only thing that knows what went wrong and the message is its own.
    let (cfg, warnings) = load_explicit(
        &{
            let p = dir.path().join("badbool.yaml");
            fs::write(&p, "agents:\n  x: {model: m, no_save: 1}\n").unwrap();
            p
        },
        &env,
    );
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].ends_with(" (file ignored)"));
    assert_eq!(cfg, Config::default());

    // Empty file: a valid, empty config.
    let (cfg, warnings) = load_explicit(&dir.path().join("empty.yaml"), &env);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg, Config::default());
}

// ---------------------------------------------------------------- the managed `mcp_servers:` block

/// The block rewrite through the public seam, on a file the loader then reads back: what `iota mcp add`
/// writes into `-c <file>` (or the scope's own file) is exactly the `mcp_servers:` section, and the rest of the
/// document — comments, the layer order, the odd indentation — comes back byte for byte.
#[test]
fn the_mcp_servers_block_is_rewritten_in_place_and_nothing_else_moves() {
    use iota::cmd::McpServerConfig;
    use iota::cmd::edit::{read_mcp_servers, write_mcp_servers};

    let (dir, _dirs) = temp_project(&[]);
    let path = dir.path().join("explicit.yaml");
    let before = "\
# my config
providers:
  openai: {key: k}      # inline
models:
  gpt: openai:gpt-5

mcp_servers:
  fs:
    command: npx
    args: [-y, server-fs]

# agents come last
agents:
  default:
    model: gpt
";
    fs::write(&path, before).unwrap();

    let read = read_mcp_servers(&path).expect("read");
    assert_eq!(read.text, before);
    assert_eq!(read.servers.keys().collect::<Vec<_>>(), ["fs"]);

    let mut next = read.servers.clone();
    next.insert(
        "gh".to_owned(),
        McpServerConfig {
            url: "https://gh.example/mcp".to_owned(),
            headers: [("Authorization".to_owned(), "Bearer ${env:GH}".to_owned())]
                .into_iter()
                .collect(),
            ..McpServerConfig::default()
        },
    );
    write_mcp_servers(&path, &read.text, &next).expect("write");

    let after = fs::read_to_string(&path).unwrap();
    assert_eq!(
        after,
        "\
# my config
providers:
  openai: {key: k}      # inline
models:
  gpt: openai:gpt-5

mcp_servers:
  fs:
    command: npx
    args:
    - -y
    - server-fs
  gh:
    url: https://gh.example/mcp
    headers:
      Authorization: Bearer ${env:GH}

# agents come last
agents:
  default:
    model: gpt
"
    );
    // The loader reads the result as the two servers, with the other layers intact.
    let (cfg, warnings) = load_explicit(&path, &Env::default());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg.mcp_servers, next);
    assert_eq!(cfg.agents.len(), 1);
    assert_eq!(cfg.models.len(), 1);

    // Removing the last entry removes the block; the blank line that preceded it closes up with the one
    // that followed, and the rest is untouched.
    let read = read_mcp_servers(&path).expect("read");
    write_mcp_servers(&path, &read.text, &std::collections::BTreeMap::new()).expect("write");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "\
# my config
providers:
  openai: {key: k}      # inline
models:
  gpt: openai:gpt-5


# agents come last
agents:
  default:
    model: gpt
"
    );

    // A file that does not exist yet reads as empty and is created by the write, block alone.
    let fresh = dir.path().join("new").join("fresh.yaml");
    let read = read_mcp_servers(&fresh).expect("missing is empty");
    assert_eq!(read, iota::cmd::edit::FileServers::default());
    write_mcp_servers(&fresh, "", &next).expect("write creates the file and its directory");
    let (cfg, _) = load_explicit(&fresh, &Env::default());
    assert_eq!(cfg.mcp_servers, next);
}

/// `models.<name>.moderation`: absent by default, kept verbatim on any type (a run on another type warns, as
/// for `json_edits`), and refused with the file that wrote a level the API does not have.
#[test]
fn moderation_is_an_optional_model_key() {
    let (cfg, warnings) = parse_warned(
        "providers:\n  v: {type: images}\n  o: {type: openai}\nmodels:\n  a: {provider: v, id: x, moderation: auto}\n  l: {provider: v, id: x, moderation: low}\n  n: {provider: v, id: x}\n  t: {provider: o, id: x, moderation: low}\n",
    );
    let cfg = cfg.expect("loads");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(cfg.models["a"].moderation, "auto");
    assert_eq!(cfg.models["l"].moderation, "low");
    assert_eq!(cfg.models["n"].moderation, "");
    assert_eq!(cfg.models["t"].moderation, "low");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.yaml");
    fs::write(
        &path,
        "models:\n  m: {provider: v, id: x, moderation: high}\n",
    )
    .unwrap();
    let (cfg, _) = try_load_explicit(&path, &Env::default());
    assert_eq!(
        cfg.expect_err("an unknown level fails the load")
            .to_string(),
        format!(
            "config {}: models.m.moderation: unknown moderation (want auto, low)",
            path.display()
        )
    );
}

/// The project file is merged only when `admit` lets it in, and `admit` is shown the project file alone —
/// never the home file or `-c` — with the bytes that are merged. Refused, the home config is in force.
#[test]
fn config_admit_gates_the_project_layer_alone() {
    let (dir, dirs) = temp_project(&[
        (
            "home/.iota.yaml",
            "providers:\n  home_only: {type: openai, key: h}\n",
        ),
        (
            ".iota.yaml",
            "providers:\n  cwd_only: {type: openai, key: c}\nmcp_servers:\n  fs: {command: cwd-fs}\n",
        ),
        (
            "explicit.yaml",
            "providers:\n  ex: {type: openai, key: e}\n",
        ),
    ]);
    let env = Env::default().with_dirs(dirs.clone());
    let project = dir.path().join(".iota.yaml");

    let mut shown = Vec::new();
    let cfg = Config::load(
        None,
        &env,
        &mut |path, bytes, _| {
            shown.push((path.to_path_buf(), bytes.to_vec()));
            false
        },
        &mut |w| panic!("unexpected warning {w}"),
    )
    .expect("loads");
    assert_eq!(
        shown,
        [(project.clone(), std::fs::read(&project).expect("read"))]
    );
    assert_eq!(cfg.providers.keys().collect::<Vec<_>>(), ["home_only"]);
    assert!(cfg.mcp_servers.is_empty(), "nothing of the project file");

    let cfg = Config::load(None, &env, &mut |_, _, _| true, &mut |_| {}).expect("loads");
    assert_eq!(
        cfg.providers.keys().collect::<Vec<_>>(),
        ["cwd_only", "home_only"]
    );

    // `-c` is the user's own file: never put to the gate.
    let cfg = Config::load(
        Some(&dir.path().join("explicit.yaml")),
        &env,
        &mut |_, _, _| panic!("-c is not gated"),
        &mut |_| {},
    )
    .expect("loads");
    assert_eq!(cfg.providers.keys().collect::<Vec<_>>(), ["ex"]);

    // Run in the home directory, the working directory's file IS the home file: not a project file.
    let home_dirs = iota::app::HostDirs {
        cwd: dirs.home.clone(),
        ..dirs
    };
    assert_eq!(Config::project_file(None, &home_dirs), None);
    let cfg = Config::load(
        None,
        &Env::default().with_dirs(home_dirs),
        &mut |_, _, _| panic!("the home file is not gated"),
        &mut |_| {},
    )
    .expect("loads");
    assert_eq!(cfg.providers.keys().collect::<Vec<_>>(), ["home_only"]);
}

/// The file a choice made in the TUI (Ctrl+G's editor) is written into: `-c <file>` when given, else
/// the home's existing `.iota.yaml` or `.iota.yml`, else a new `~/.iota.yaml` — never the working
/// directory's project file; nothing without a home.
#[test]
fn the_user_file_is_the_explicit_or_the_homes_never_the_projects() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (home, cwd) = (dir.path().join("home"), dir.path().join("repo"));
    std::fs::create_dir_all(&home).expect("home");
    std::fs::create_dir_all(&cwd).expect("cwd");
    std::fs::write(cwd.join(".iota.yaml"), "{}\n").expect("project");
    let dirs = iota::app::HostDirs {
        home: Some(home.clone()),
        cwd: Some(cwd),
        ..iota::app::HostDirs::default()
    };
    assert_eq!(
        Config::user_file(None, &dirs),
        Some(home.join(".iota.yaml"))
    );
    std::fs::write(home.join(".iota.yml"), "{}\n").expect("yml");
    assert_eq!(Config::user_file(None, &dirs), Some(home.join(".iota.yml")));
    let explicit = dir.path().join("mine.yaml");
    assert_eq!(Config::user_file(Some(&explicit), &dirs), Some(explicit));
    let homeless = iota::app::HostDirs { home: None, ..dirs };
    assert_eq!(Config::user_file(None, &homeless), None);
}
