use std::ffi::OsString;
use std::io::Write;
use std::num::{NonZeroU32, NonZeroU64};

use super::{
    Config, ConfigLayer, GetAppsRegion, InvalidProxyUrl, NetworkLayer, ProxyUrl, TapTapRegion,
    XiaomiGetAppsLayer,
};
use crate::Error;
use crate::model::Abi;

const NO_ENV: [(OsString, OsString); 0] = [];
const STORES: &[&str] = &[
    "first",
    "second",
    "third",
    "f-droid",
    "galaxy-store",
    "google-play",
    "taptap",
    "xiaomi-getapps",
];

fn env(vars: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    vars.iter()
        .map(|(name, value)| (name.into(), value.into()))
        .collect()
}

fn file(text: &str) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(text.as_bytes()).unwrap();
    file
}

fn user_agent(name: &str) -> ConfigLayer {
    ConfigLayer {
        network: NetworkLayer {
            user_agent: Some(name.into()),
            ..NetworkLayer::default()
        },
        ..ConfigLayer::default()
    }
}

fn invalid_config(result: Result<Config, Error>) -> String {
    match result {
        Err(Error::InvalidConfig(message)) => message,
        other => panic!("expected InvalidConfig, got {other:?}"),
    }
}

fn load(
    text: &str,
    env: impl IntoIterator<Item = (OsString, OsString)>,
    cli: ConfigLayer,
) -> Result<Config, Error> {
    Config::load_from(Some(file(text).path()), None, env, cli, STORES)
}

#[test]
fn command_line_overrides_environment_overrides_file() {
    let text = "
        [network]
        user_agent = 'file'
        connect_timeout_secs = 1
        read_timeout_secs = 1
    ";
    let vars = env(&[
        ("APKHAUL_USER_AGENT", "env"),
        ("APKHAUL_READ_TIMEOUT_SECS", "2"),
        ("UNRELATED", "x"),
    ]);

    let config = load(text, vars.clone(), user_agent("cli")).unwrap();
    assert_eq!(config.network.user_agent, "cli");
    assert_eq!(config.network.read_timeout_secs.get(), 2);
    assert_eq!(config.network.connect_timeout_secs.get(), 1);

    let config = load(text, vars, ConfigLayer::default()).unwrap();
    assert_eq!(config.network.user_agent, "env");

    let config = load(text, NO_ENV, ConfigLayer::default()).unwrap();
    assert_eq!(config.network.user_agent, "file");
}

#[test]
fn every_network_option_can_come_from_any_layer() {
    let text = "
        [network]
        proxy = 'http://proxy.example:3128'
        connect_timeout_secs = 5
        read_timeout_secs = 6
        user_agent = 'agent'
    ";
    let vars = env(&[
        ("APKHAUL_PROXY", "http://proxy.example:3128"),
        ("APKHAUL_CONNECT_TIMEOUT_SECS", "5"),
        ("APKHAUL_READ_TIMEOUT_SECS", "6"),
        ("APKHAUL_USER_AGENT", "agent"),
    ]);
    let expected = NetworkLayer {
        proxy: Some("http://proxy.example:3128".parse().unwrap()),
        connect_timeout_secs: NonZeroU64::new(5),
        read_timeout_secs: NonZeroU64::new(6),
        user_agent: Some("agent".into()),
    };

    assert_eq!(ConfigLayer::from_toml(text).unwrap().network, expected);
    let cli = ConfigLayer {
        network: expected,
        ..ConfigLayer::default()
    };
    let from_file = load(text, NO_ENV, ConfigLayer::default()).unwrap();
    assert_eq!(load("", vars, ConfigLayer::default()).unwrap(), from_file);
    assert_eq!(load("", NO_ENV, cli).unwrap(), from_file);
    assert_ne!(from_file, Config::default());
}

#[test]
fn lookup_of_signers_can_be_turned_off_and_on_in_any_layer() {
    const VARIABLE: &str = "APKHAUL_SIGNERS_GOOGLE_PLAY";
    let asks = |text: &str, vars: &[(&str, &str)], cli: Option<bool>| {
        let mut layer = ConfigLayer::default();
        layer.signers.google_play = cli;
        load(text, env(vars), layer).unwrap().signers.google_play
    };
    let off = "[signers]\ngoogle_play = false";

    assert!(asks("", &[], None));
    assert!(!asks(off, &[], None));
    assert!(asks(off, &[(VARIABLE, "true")], None));
    assert!(!asks("", &[(VARIABLE, "false")], None));
    assert!(asks(off, &[(VARIABLE, "false")], Some(true)));
    let message = invalid_config(load(
        "signers.google = false",
        NO_ENV,
        ConfigLayer::default(),
    ));
    assert!(message.contains("google"), "{message}");
}

#[test]
fn weekly_update_can_be_turned_off_and_on_in_any_layer() {
    const VARIABLE: &str = "APKHAUL_SIGNERS_AUTO_UPDATE";
    let updates = |text: &str, vars: &[(&str, &str)], cli: Option<bool>| {
        let mut layer = ConfigLayer::default();
        layer.signers.auto_update = cli;
        let signers = load(text, env(vars), layer).unwrap().signers;
        assert!(signers.google_play);
        signers.auto_update
    };
    let off = "[signers]\nauto_update = false";

    assert!(updates("", &[], None));
    assert!(!updates(off, &[], None));
    assert!(updates(off, &[(VARIABLE, "true")], None));
    assert!(!updates("", &[(VARIABLE, "false")], None));
    assert!(updates(off, &[(VARIABLE, "false")], Some(true)));
}

#[test]
fn store_options_are_merged_by_store() {
    let lower = "
        [network]
        proxy = 'http://shared.example'
        [stores.first]
        proxy = 'http://first.example'
        max_concurrent_requests = 1
        min_request_interval_ms = 100
        [stores.second]
        proxy = 'http://second.example'
        max_concurrent_requests = 1
        min_request_interval_ms = 100
        [stores.third]
    ";
    let upper = "
        [stores.first]
        proxy = 'socks5://upper.example'
        max_concurrent_requests = 2
        min_request_interval_ms = 200
        [stores.second]
    ";

    let config = load(lower, NO_ENV, ConfigLayer::from_toml(upper).unwrap()).unwrap();

    for (id, proxy, requests, interval) in [
        ("first", "socks5://upper.example", 2, 200),
        ("second", "http://second.example", 1, 100),
        ("third", "http://shared.example", 4, 0),
        ("f-droid", "http://shared.example", 4, 0),
    ] {
        let store = config.store(id);
        assert_eq!(store.proxy.unwrap().to_string(), proxy);
        assert_eq!(store.max_concurrent_requests.get(), requests);
        assert_eq!(
            store.min_request_interval_ms.map_or(0, NonZeroU32::get),
            interval
        );
    }
}

#[test]
fn shared_proxy_overrides_store_proxies_of_lower_layers_only() {
    let lower = "stores.first.proxy = 'http://first.example'";
    let upper = "
        network.proxy = 'http://upper.example'
        stores.second.proxy = 'http://second.example'
    ";

    let config = load(lower, NO_ENV, ConfigLayer::from_toml(upper).unwrap()).unwrap();

    let proxy = |id| config.store(id).proxy.unwrap().to_string();
    assert_eq!(proxy("first"), "http://upper.example");
    assert_eq!(proxy("second"), "http://second.example");
}

#[test]
fn proxy_url_is_checked() {
    for url in [
        "http://proxy.example",
        "https://proxy.example:3128/",
        "socks5://user:p%2Fw@[::1]:1080",
        "socks5h://127.0.0.1",
    ] {
        assert!(url.parse::<ProxyUrl>().is_ok(), "{url}");
    }
    for url in [
        "",
        "proxy.example:3128",
        "ftp://proxy.example",
        "socks4://proxy.example",
        "socks5://",
        "socks5://:1080",
        "http://user:1/2@proxy.example",
        "http://user:1?2@proxy.example",
        "http://user:1#2@proxy.example",
        "socks5://user%3A1%40proxy.example:1080",
    ] {
        assert_eq!(url.parse::<ProxyUrl>(), Err(InvalidProxyUrl), "{url}");
    }
}

#[test]
fn unknown_keys_are_rejected_at_every_level() {
    for (text, key, line) in [
        ("[netwrok]", "netwrok", "line 1"),
        ("[network]\nproxi = 'http://p.example'", "proxi", "line 2"),
        ("[stores.f-droid]\n\nprxy = 'x'", "prxy", "line 3"),
        ("[repositories.mine]\nuri = 'x'", "uri", "line 2"),
    ] {
        let message = invalid_config(load(text, NO_ENV, ConfigLayer::default()));
        assert!(message.contains(key), "{message}");
        assert!(message.contains(line), "{message}");
    }

    let vars = env(&[("APKHAUL_PROXI", "http://p.example")]);
    let message = invalid_config(load("", vars, ConfigLayer::default()));
    assert!(message.contains("APKHAUL_PROXI"), "{message}");
}

#[test]
fn unknown_stores_are_rejected() {
    let result = load("[stores.f-driod]", NO_ENV, ConfigLayer::default());

    let message = invalid_config(result);
    assert!(message.contains("\"f-driod\""), "{message}");
    assert!(message.contains("f-droid"), "{message}");
}

#[test]
fn sources_come_from_the_highest_layer_that_has_them() {
    let text = "sources = ['first', 'f-droid']";
    let vars = env(&[("APKHAUL_SOURCES", "third, microg,third")]);
    let cli = ConfigLayer::from_toml("sources = ['second']").unwrap();
    let sources = |text, vars, cli| load(text, vars, cli).unwrap().sources;
    let some = |ids: &[&str]| Some(ids.iter().map(|id| (*id).to_owned()).collect());

    let found = sources(text, vars.clone(), cli);
    assert_eq!(found, some(&["second"]));
    let found = sources(text, vars, ConfigLayer::default());
    assert_eq!(found, some(&["third", "microg", "third"]));
    let found = sources(text, env(&[]), ConfigLayer::default());
    assert_eq!(found, some(&["first", "f-droid"]));
    let found = sources("", env(&[("APKHAUL_SOURCES", "")]), ConfigLayer::default());
    assert_eq!(found, None);
}

#[test]
fn sources_must_be_known_stores() {
    let mine = format!(
        "sources = ['mine']\n[repositories.mine]\nurl = 'https://example.org/repo'\nfingerprint = '{}'",
        "aa".repeat(32)
    );
    load(&mine, NO_ENV, ConfigLayer::default()).unwrap();

    for (text, vars, expected) in [
        ("sources = ['mine']", env(&[]), "unknown store \"mine\""),
        ("sources = []", env(&[]), "empty"),
        ("sources = 'f-droid'", env(&[]), "expected a sequence"),
        (
            "",
            env(&[("APKHAUL_SOURCES", "first;second")]),
            "unknown store \"first;second\"",
        ),
        (
            "",
            env(&[("APKHAUL_SOURCES", "first,")]),
            "unknown store \"\"",
        ),
    ] {
        let message = invalid_config(load(text, vars, ConfigLayer::default()));
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn repositories_are_merged_by_option() {
    let text = "
        [repositories.mine]
        url = 'https://example.org/repo'
        fingerprint = 'aa'
        mirrors = ['https://one.example/repo', 'https://two.example/repo']
    ";
    let cli = ConfigLayer::from_toml(&format!(
        "[repositories.mine]\nfingerprint = '{}'\nmirrors = []",
        "bb".repeat(32)
    ));
    let config = load(text, NO_ENV, cli.unwrap()).unwrap();

    let mine = &config.repositories["mine"];
    let url = mine.url.as_ref().unwrap().expose();
    assert_eq!(url.as_str(), "https://example.org/repo");
    assert_eq!(mine.fingerprint, Some("bb".repeat(32)));
    assert_eq!(mine.mirrors, Some(Vec::new()));
}

#[test]
fn added_repository_is_a_store() {
    let mine = format!(
        "[repositories.mine]\nurl = 'https://example.org/repo'\nfingerprint = '{}'\n",
        "aa".repeat(32)
    );
    let options = "[stores.mine]\nmax_concurrent_requests = 1";
    let config = load(&format!("{mine}{options}"), NO_ENV, ConfigLayer::default());
    assert_eq!(
        config.unwrap().store("mine").max_concurrent_requests.get(),
        1
    );

    invalid_config(load(options, NO_ENV, ConfigLayer::default()));
    let misspelled = format!("{mine}[stores.mime]");
    let message = invalid_config(load(&misspelled, NO_ENV, ConfigLayer::default()));
    let known = "f-droid, first, galaxy-store, google-play, guardianproject, izzyondroid, microg, \
                 mine, second, taptap, third, xiaomi-getapps";
    assert!(message.ends_with(known), "{message}");
    let taken = mine.replace("mine", "second");
    let message = invalid_config(load(&taken, NO_ENV, ConfigLayer::default()));
    assert!(message.contains("\"second\""), "{message}");
    let built_in = "[repositories.f-droid]\nurl = 'https://mirror.example/repo'";
    load(built_in, NO_ENV, ConfigLayer::default()).unwrap();
}

#[test]
fn malformed_repository_is_rejected_at_once() {
    let message = invalid_config(load(
        "[repositories.mine]\nurl = 'https://example.org/repo'",
        NO_ENV,
        ConfigLayer::default(),
    ));
    assert!(message.contains("fingerprint"), "{message}");

    let message = invalid_config(load(
        "[repositories.mine]\nurl = 'user:secret@example.org'",
        NO_ENV,
        ConfigLayer::default(),
    ));
    assert!(!message.contains("secret"), "{message}");
}

#[test]
fn variable_in_the_wrong_case_is_not_ignored() {
    let vars = env(&[("apkhaul_User_Agent", "env")]);

    let result = load("", vars, ConfigLayer::default());

    if cfg!(windows) {
        assert_eq!(result.unwrap().network.user_agent, "env");
    } else {
        let message = invalid_config(result);
        assert!(message.contains("apkhaul_User_Agent"), "{message}");
    }
}

#[test]
fn defaults_are_those_in_the_documentation() {
    let network = Config::default().network;

    assert_eq!(network.proxy, None);
    assert_eq!(network.connect_timeout_secs.get(), 10);
    assert_eq!(network.read_timeout_secs.get(), 30);
    let user_agent = concat!("apkhaul/", env!("CARGO_PKG_VERSION"));
    assert_eq!(network.user_agent, user_agent);
}

#[test]
fn malformed_values_are_rejected_without_repeating_secrets() {
    for text in [
        "\nnetwork = 'http://user:hunter2@proxy.example'",
        "\nstores = 'http://user:hunter2@proxy.example'",
        "[stores]\nf-droid = 'http://user:hunter2@proxy.example'",
        "[network]\nconnect_timeout_secs = 'hunter2, expected hunter2'",
        "[network]\nproxy = http://user:hunter2@proxy.example",
        "[network]\nproxy = ['http://user:hunter2@proxy.example']",
        "[network]\nproxy = 'ftp://user:hunter2@proxy.example'",
        "[network]\nproxy = 'http://user:hunter2@'",
        "[network]\nproxy = 'http://user:hunter2@proxy.example",
        "[network]\nproxy = { url = 'http://user:hunter2@proxy.example' }",
        "[network]\nconnect_timeout_secs = 0 # hunter2",
    ] {
        let message = invalid_config(load(text, NO_ENV, ConfigLayer::default()));
        assert!(message.contains("line 2"), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
    for (name, value) in [
        ("APKHAUL_PROXY", "user:hunter2@proxy.example:3128"),
        ("APKHAUL_CONNECT_TIMEOUT_SECS", "0"),
        ("APKHAUL_READ_TIMEOUT_SECS", "soon"),
        ("APKHAUL_SIGNERS_GOOGLE_PLAY", "no"),
        ("APKHAUL_SIGNERS_AUTO_UPDATE", "weekly"),
    ] {
        let vars = env(&[(name, value)]);
        let message = invalid_config(load("", vars, ConfigLayer::default()));
        assert!(message.contains(name), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}

#[test]
fn error_says_what_was_expected() {
    for (text, expected) in [
        ("[network]\nconnect_timeout_secs = 0", "a nonzero u64"),
        ("\nnetwork = 'x'", "a table"),
        ("[stores]\nf-droid = 'x'", "a table"),
    ] {
        let error = ConfigLayer::from_toml(text).unwrap_err();
        let expected = format!("invalid configuration: line 2: expected {expected}");
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn proxy_password_is_visible_only_through_expose() {
    let text = "network.proxy = 'http://user:hunter2@proxy.example:3128'";
    let layer = ConfigLayer::from_toml(text).unwrap();
    let config = Config::from(layer.clone());

    for output in [
        format!("{layer:?}"),
        format!("{config:?}"),
        serde_json::to_string(&config).unwrap(),
        config.network.proxy.as_ref().unwrap().to_string(),
    ] {
        assert!(output.contains("http://proxy.example:3128"), "{output}");
        assert!(!output.contains("hunter2"), "{output}");
    }
    let proxy = config.network.proxy.unwrap();
    assert_eq!(proxy.expose().password(), Some("hunter2"));
}

#[test]
fn empty_variables_count_as_unset() {
    let vars = env(&[
        ("APKHAUL_CONFIG", ""),
        ("APKHAUL_PROXY", ""),
        ("APKHAUL_READ_TIMEOUT_SECS", ""),
    ]);

    let config = Config::load_from(None, None, vars, ConfigLayer::default(), STORES).unwrap();

    assert_eq!(config, Config::default());
}

#[cfg(unix)]
#[test]
fn variable_that_is_not_unicode_is_rejected() {
    use std::os::unix::ffi::OsStringExt;

    let bad = || OsString::from_vec(vec![0xff]);
    let vars = [("APKHAUL_USER_AGENT".into(), bad())];
    let message = invalid_config(load("", vars, ConfigLayer::default()));
    assert!(message.contains("APKHAUL_USER_AGENT"), "{message}");

    let unrelated = [("OTHER".into(), bad()), (bad(), "x".into())];
    load("", unrelated, ConfigLayer::default()).unwrap();
}

#[test]
fn only_the_default_file_may_be_missing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("config.toml");
    let cli = ConfigLayer::default;

    let config = Config::load_from(None, Some(missing.clone()), NO_ENV, cli(), STORES).unwrap();
    assert_eq!(config, Config::default());

    let explicit = Config::load_from(Some(&missing), None, NO_ENV, cli(), STORES);
    assert!(matches!(explicit, Err(Error::Io { .. })), "{explicit:?}");

    let vars = [("APKHAUL_CONFIG".into(), missing.clone().into())];
    let from_env = Config::load_from(None, None, vars, cli(), STORES);
    assert!(matches!(from_env, Err(Error::Io { .. })), "{from_env:?}");

    let unreadable = Config::load_from(None, Some(dir.path().into()), NO_ENV, cli(), STORES);
    assert!(
        matches!(unreadable, Err(Error::Io { .. })),
        "{unreadable:?}"
    );
}

#[test]
fn named_file_wins_over_the_environment_and_the_default() {
    let named = file("network.user_agent = 'named'");
    let from_env = file("network.user_agent = 'env'");
    let default = file("network.user_agent = 'default'");
    let vars = [("APKHAUL_CONFIG".into(), from_env.path().into())];
    let load = |path, vars: &[(OsString, OsString)]| {
        let default = Some(default.path().to_owned());
        Config::load_from(path, default, vars.to_vec(), ConfigLayer::default(), STORES)
            .unwrap()
            .network
            .user_agent
    };

    assert_eq!(load(Some(named.path()), &vars), "named");
    assert_eq!(load(None, &vars), "env");
    assert_eq!(load(None, &[]), "default");
}

/// Runs itself in a child process, because a test can't change its own environment safely.
#[test]
fn load_uses_the_environment_and_the_default_file() {
    const CHILD: &str = "TEST_LOAD_IN_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let config = Config::load(None, user_agent("cli"), STORES).unwrap();
        assert_eq!(config.network.user_agent, "cli");
        assert_eq!(config.network.read_timeout_secs.get(), 2);
        assert_eq!(config.network.connect_timeout_secs.get(), 1);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("apkhaul")).unwrap();
    let text = "[network]\nconnect_timeout_secs = 1\nread_timeout_secs = 1";
    std::fs::write(dir.path().join("apkhaul").join("config.toml"), text).unwrap();

    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("APKHAUL_") {
            command.env_remove(name);
        }
    }
    let output = command
        .arg("config::tests::load_uses_the_environment_and_the_default_file")
        .args(["--exact", "--nocapture"])
        .env("XDG_CONFIG_HOME", dir.path())
        .env("APPDATA", dir.path())
        .env("APKHAUL_READ_TIMEOUT_SECS", "2")
        .env(CHILD, "1")
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
}

#[test]
fn file_that_is_not_utf_8_is_malformed() {
    let mut file = file("");
    file.write_all(&[0xff]).unwrap();

    let cli = ConfigLayer::default();
    let message = invalid_config(Config::load_from(
        Some(file.path()),
        None,
        NO_ENV,
        cli,
        STORES,
    ));

    assert!(message.contains("UTF-8"), "{message}");
}

#[test]
fn error_names_the_file() {
    let file = file("typo = 1");

    let cli = ConfigLayer::default();
    let result = Config::load_from(Some(file.path()), None, NO_ENV, cli, STORES);

    let message = invalid_config(result);
    let path = file.path().display().to_string();
    assert!(message.contains(&path), "{message}");
}

const AAS: &str = "aas_et/hunter2";
const AUTH: &str = "ya29.hunter2";

/// Loads three layers with options of Google Play and returns the credentials.
fn credentials(
    file: &str,
    vars: &[(&str, &str)],
    cli: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    let table = |options: &str| format!("[stores.google-play]\n{options}");
    let cli = ConfigLayer::from_toml(&table(cli)).unwrap();
    let config = load(&table(file), env(vars), cli).unwrap().google_play;
    let token = |token: Option<super::Secret>| token.map(|token| token.expose().to_owned());
    (
        config.email,
        token(config.aas_token),
        token(config.auth_token),
    )
}

fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

#[test]
fn credentials_come_from_the_highest_layer() {
    let file = "email = 'file@example.com'\naas_token = 'file'";
    let vars = [
        ("GOOGLE_EMAIL", "env@example.com"),
        ("GOOGLE_AAS_TOKEN", "env"),
    ];
    let cli = "email = 'cli@example.com'\naas_token = 'cli'";

    for (vars, cli, winner) in [
        (&vars[..], cli, "cli"),
        (&vars, "", "env"),
        (&[], "", "file"),
    ] {
        let expected = (some(&format!("{winner}@example.com")), some(winner), None);
        assert_eq!(credentials(file, vars, cli), expected);
    }
}

#[test]
fn both_tokens_of_a_layer_are_kept() {
    let vars = [
        ("GOOGLE_EMAIL", "env@example.com"),
        ("GOOGLE_AAS_TOKEN", AAS),
        ("GOOGLE_AUTH_TOKEN", AUTH),
    ];

    let expected = (some("env@example.com"), some(AAS), some(AUTH));
    assert_eq!(credentials("", &vars, ""), expected);
}

#[test]
fn token_of_a_lower_layer_does_not_compete() {
    let file = "email = 'file@example.com'\naas_token = 'aas'";
    let expected = (None, None, some("auth"));

    assert_eq!(credentials(file, &[], "auth_token = 'auth'"), expected);
    let vars = [("GOOGLE_AUTH_TOKEN", "auth")];
    assert_eq!(credentials(file, &vars, ""), expected);
}

#[test]
fn token_is_combined_only_with_an_email_that_can_belong_to_it() {
    let vars = [("GOOGLE_AAS_TOKEN", "env")];
    // The email in the file has no other purpose.
    let expected = (some("a@example.com"), some("env"), None);
    assert_eq!(credentials("email = 'a@example.com'", &vars, ""), expected);
    // It belongs to the token in the file.
    let file = "email = 'a@example.com'\naas_token = 'file'";
    assert_eq!(credentials(file, &vars, ""), (None, some("env"), None));

    // Another email means another account, whose token isn't known.
    let expected = (some("b@example.com"), None, None);
    assert_eq!(credentials(file, &[], "email = 'b@example.com'"), expected);
    let expected = (some("A@example.com"), some("file"), None);
    assert_eq!(credentials(file, &[], "email = 'A@example.com'"), expected);
    let expected = (some("b@example.com"), some("file"), None);
    let cli = "email = 'b@example.com'";
    assert_eq!(credentials("aas_token = 'file'", &[], cli), expected);
}

#[test]
fn credentials_of_three_layers_are_combined_by_the_same_rules() {
    let (email, aas) = ("GOOGLE_EMAIL", "GOOGLE_AAS_TOKEN");
    for (file, var, cli, expected) in [
        (
            "email = 'file@example.com'",
            (aas, "env"),
            "aas_token = 'cli'",
            ("file@example.com", "cli"),
        ),
        (
            "email = 'file@example.com'",
            (aas, "env"),
            "email = 'cli@example.com'",
            ("cli@example.com", "env"),
        ),
        (
            "aas_token = 'file'",
            (email, "env@example.com"),
            "aas_token = 'cli'",
            ("env@example.com", "cli"),
        ),
        (
            "aas_token = 'file'",
            (email, "env@example.com"),
            "email = 'cli@example.com'",
            ("cli@example.com", "file"),
        ),
    ] {
        let expected = (some(expected.0), some(expected.1), None);
        assert_eq!(credentials(file, &[var], cli), expected);
    }
}

#[test]
fn empty_google_variables_count_as_unset() {
    let file = "email = 'file@example.com'\naas_token = 'file'";
    let vars = [
        ("GOOGLE_EMAIL", ""),
        ("GOOGLE_AAS_TOKEN", ""),
        ("GOOGLE_AUTH_TOKEN", ""),
    ];

    let expected = (some("file@example.com"), some("file"), None);
    assert_eq!(credentials(file, &vars, ""), expected);
    assert_eq!(credentials("", &vars, ""), (None, None, None));
    let vars = [("GOOGLE_AAS_TOKEN", ""), ("GOOGLE_AUTH_TOKEN", "auth")];
    assert_eq!(credentials("", &vars, ""), (None, None, some("auth")));
}

#[test]
fn google_variables_of_other_programs_are_ignored() {
    let vars = env(&[
        ("GOOGLE_APPLICATION_CREDENTIALS", "x"),
        ("google_email", "x"),
        ("GOOGLE_EMAILS", "x"),
    ]);

    let email = load("", vars, ConfigLayer::default())
        .unwrap()
        .google_play
        .email;

    assert_eq!(email.is_some(), cfg!(windows));
}

#[test]
fn options_of_google_play_have_defaults_and_can_be_overridden() {
    let defaults = Config::default().google_play;
    assert_eq!(defaults, super::GooglePlayLayer::default().into());
    assert_eq!((&*defaults.locale, &*defaults.timezone), ("en_US", "UTC"));
    assert!(defaults.split_apk && defaults.include_additional_files);
    assert!(!defaults.accept_tos && !defaults.include_dex_metadata);

    let file = "
        [stores.google-play]
        proxy = 'http://p.example'
        max_concurrent_requests = 1
        min_request_interval_ms = 100
        accept_tos = true
        device = 'lower'
        device_properties_file = 'lower.properties'
        locale = 'de_DE'
        timezone = 'Europe/Berlin'
        split_apk = false
        include_dex_metadata = true
        include_additional_files = false
    ";
    let config = load(file, NO_ENV, ConfigLayer::default()).unwrap();
    let store = config.store("google-play");
    assert_eq!(store.proxy.unwrap().to_string(), "http://p.example");
    assert_eq!(store.max_concurrent_requests.get(), 1);
    assert_eq!(
        store.min_request_interval_ms.map(NonZeroU32::get),
        Some(100)
    );
    let lower = super::GooglePlayConfig {
        accept_tos: true,
        device: some("lower"),
        device_properties_file: Some("lower.properties".into()),
        locale: "de_DE".into(),
        timezone: "Europe/Berlin".into(),
        split_apk: false,
        include_dex_metadata: true,
        include_additional_files: false,
        ..defaults
    };
    assert_eq!(config.google_play, lower);

    let cli = "
        [stores.google-play]
        accept_tos = false
        device = 'upper'
        device_properties_file = 'upper.properties'
        locale = 'fr_FR'
        timezone = 'Europe/Paris'
        split_apk = true
        include_dex_metadata = false
        include_additional_files = true
    ";
    let config = load(file, NO_ENV, ConfigLayer::from_toml(cli).unwrap()).unwrap();
    let upper = super::GooglePlayConfig {
        accept_tos: false,
        device: some("upper"),
        device_properties_file: Some("upper.properties".into()),
        locale: "fr_FR".into(),
        timezone: "Europe/Paris".into(),
        split_apk: true,
        include_dex_metadata: false,
        include_additional_files: true,
        ..lower
    };
    assert_eq!(config.google_play, upper);
}

#[test]
fn device_of_another_properties_file_is_forgotten() {
    let lower = "stores.google-play.device = 'lower'";
    let load = |cli| {
        let cli = ConfigLayer::from_toml(cli).unwrap();
        load(lower, NO_ENV, cli).unwrap().google_play.device
    };

    let file = "stores.google-play.device_properties_file = 'upper.properties'";
    assert_eq!(load(file), None);
    assert_eq!(load("stores.google-play.locale = 'de'"), some("lower"));
}

#[test]
fn options_of_google_play_are_unknown_to_other_stores() {
    for key in [
        "email",
        "aas_token",
        "auth_token",
        "accept_tos",
        "device",
        "device_properties_file",
        "locale",
        "timezone",
        "split_apk",
        "include_dex_metadata",
        "include_additional_files",
    ] {
        let text = format!("[stores.f-droid]\n{key} = 'hunter2'");
        let message = invalid_config(load(&text, NO_ENV, ConfigLayer::default()));
        let expected = format!("line 2: unknown field `{key}`");
        assert!(message.contains(&expected), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
    let text = "[stores.google-play]\naas-token = 'hunter2'";
    let message = invalid_config(load(text, NO_ENV, ConfigLayer::default()));
    assert!(message.contains("line 2: unknown field `aas-token`"));
}

#[test]
fn malformed_tokens_are_rejected_without_repeating_them() {
    for token in ["hunter2 x", "hunter2\\n", "", "hunter2é"] {
        for key in ["aas_token", "auth_token"] {
            let text = format!("[stores.google-play]\n{key} = \"{token}\"");
            let message = invalid_config(load(&text, NO_ENV, ConfigLayer::default()));
            assert!(message.contains("line 2: a token must"), "{message}");
            assert!(!message.contains("hunter2"), "{message}");
        }
    }
    for name in ["GOOGLE_AAS_TOKEN", "GOOGLE_AUTH_TOKEN"] {
        let vars = env(&[(name, "hunter2\n")]);
        let message = invalid_config(load("", vars, ConfigLayer::default()));
        assert!(message.contains(name), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}

#[test]
fn tokens_are_visible_only_through_expose() {
    let text = format!("[stores.google-play]\naas_token = '{AAS}'\nauth_token = '{AUTH}'");
    let layer = ConfigLayer::from_toml(&text).unwrap();
    let config = Config::from(layer.clone());
    let token = config.google_play.aas_token.clone().unwrap();

    for output in [
        format!("{layer:?}"),
        format!("{config:?}"),
        serde_json::to_string(&config).unwrap(),
        token.to_string(),
    ] {
        assert!(output.contains("[hidden]"), "{output}");
        assert!(!output.contains("hunter2"), "{output}");
    }
    assert_eq!(token.expose(), AAS);
}

#[test]
fn options_of_the_galaxy_store_have_defaults_and_can_be_overridden() {
    let defaults = Config::default().galaxy_store;
    assert_eq!(defaults, super::GalaxyStoreLayer::default().into());
    let expected = super::GalaxyStoreConfig {
        device: None,
        sdk: 37,
        mcc: "262".into(),
        mnc: "01".into(),
        csc: "DBT".into(),
        arch: Abi::Arm64V8a,
    };
    assert_eq!(defaults, expected);

    let file = "
        [stores.galaxy-store]
        proxy = 'http://p.example'
        max_concurrent_requests = 1
        min_request_interval_ms = 100
        device = 'SM-LOWER'
        sdk = 30
        mcc = '450'
        mnc = '05'
        csc = 'SKC'
        arch = 'armeabi-v7a'
    ";
    let config = load(file, NO_ENV, ConfigLayer::default()).unwrap();
    let store = config.store("galaxy-store");
    assert_eq!(store.proxy.unwrap().to_string(), "http://p.example");
    assert_eq!(store.max_concurrent_requests.get(), 1);
    assert_eq!(
        store.min_request_interval_ms.map(NonZeroU32::get),
        Some(100)
    );
    let lower = super::GalaxyStoreConfig {
        device: some("SM-LOWER"),
        sdk: 30,
        mcc: "450".into(),
        mnc: "05".into(),
        csc: "SKC".into(),
        arch: Abi::ArmeabiV7a,
    };
    assert_eq!(config.galaxy_store, lower);

    let cli = "
        [stores.galaxy-store]
        device = 'SM-UPPER'
        sdk = 31
        mcc = '310'
        mnc = '410'
        csc = 'ATT'
        arch = 'arm64-v8a'
    ";
    let config = load(file, NO_ENV, ConfigLayer::from_toml(cli).unwrap()).unwrap();
    let upper = super::GalaxyStoreConfig {
        device: some("SM-UPPER"),
        sdk: 31,
        mcc: "310".into(),
        mnc: "410".into(),
        csc: "ATT".into(),
        arch: Abi::Arm64V8a,
    };
    assert_eq!(config.galaxy_store, upper);
}

#[test]
fn malformed_options_of_the_galaxy_store_are_rejected() {
    for (option, reason) in [
        ("sdk = -1", "expected u32"),
        ("sdk = '35'", "expected u32"),
        ("mcc = 262", "expected a string"),
        ("arch = 'arm'", "unknown ABI \"arm\""),
        ("abi = 'x86'", "unknown field `abi`"),
    ] {
        let text = format!("[stores.galaxy-store]\n{option}");
        let message = invalid_config(load(&text, NO_ENV, ConfigLayer::default()));
        assert!(message.contains("line 2: "), "{message}");
        assert!(message.contains(reason), "{message}");
    }
    for option in ["sdk = 35", "mcc = '262'", "arch = 'x86'"] {
        let text = format!("[stores.f-droid]\n{option}");
        let message = invalid_config(load(&text, NO_ENV, ConfigLayer::default()));
        assert!(message.contains("line 2: unknown field"), "{message}");
    }
}

#[test]
fn region_of_taptap_has_a_default_and_can_be_overridden() {
    let region = |file: &str, cli: &str| {
        let cli = ConfigLayer::from_toml(cli).unwrap();
        load(file, NO_ENV, cli).unwrap().taptap.region
    };
    let (cn, global) = (
        "[stores.taptap]\nregion = 'cn'",
        "[stores.taptap]\nregion = 'global'",
    );

    assert_eq!(region("", ""), TapTapRegion::Global);
    assert_eq!(region(cn, ""), TapTapRegion::Cn);
    assert_eq!(region(cn, "[stores.taptap]"), TapTapRegion::Cn);
    assert_eq!(region(cn, global), TapTapRegion::Global);
    assert_eq!(region(global, cn), TapTapRegion::Cn);
}

#[test]
fn taptap_also_has_the_options_of_every_store() {
    let file = "
        [stores.taptap]
        proxy = 'http://p.example'
        max_concurrent_requests = 1
        min_request_interval_ms = 100
    ";

    let config = load(file, NO_ENV, ConfigLayer::default()).unwrap();

    let store = config.store("taptap");
    assert_eq!(store.proxy.unwrap().to_string(), "http://p.example");
    assert_eq!(store.max_concurrent_requests.get(), 1);
    assert_eq!(
        store.min_request_interval_ms.map(NonZeroU32::get),
        Some(100)
    );
}

#[test]
fn malformed_options_of_taptap_are_rejected() {
    for (text, expected) in [
        (
            "[stores.taptap]\nregion = 'hunter2'",
            "line 2: expected `global` or `cn`",
        ),
        (
            "[stores.taptap]\nregions = 'cn'",
            "line 2: unknown field `regions`",
        ),
        (
            "[stores.f-droid]\nregion = 'cn'",
            "line 2: unknown field `region`",
        ),
    ] {
        let message = invalid_config(load(text, NO_ENV, ConfigLayer::default()));
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}

#[test]
fn region_of_xiaomi_getapps_has_a_default_and_can_be_overridden() {
    let region = |text: &str, cli| load(text, NO_ENV, cli).unwrap().xiaomi_getapps.region;
    let cli = |region| ConfigLayer {
        xiaomi_getapps: XiaomiGetAppsLayer { region },
        ..ConfigLayer::default()
    };
    let file = "[stores.xiaomi-getapps]\nregion = 'global'\nmax_concurrent_requests = 1";

    assert_eq!(region("", cli(None)), GetAppsRegion::Cn);
    assert_eq!(region(file, cli(None)), GetAppsRegion::Global);
    let upper = Some(GetAppsRegion::Cn);
    assert_eq!(region(file, cli(upper)), GetAppsRegion::Cn);
    assert_eq!(region("", cli(upper)), GetAppsRegion::Cn);

    let config = load(file, NO_ENV, cli(None)).unwrap();
    let store = config.store("xiaomi-getapps");
    assert_eq!(store.max_concurrent_requests.get(), 1);
}

#[test]
fn malformed_options_of_xiaomi_getapps_are_errors() {
    for (text, expected) in [
        (
            "[stores.xiaomi-getapps]\nregion = 'hunter2'",
            "line 2: expected",
        ),
        ("[stores.xiaomi-getapps]\nregion = 1", "line 2: "),
        (
            "[stores.xiaomi-getapps]\ncountry = 'x'",
            "unknown field `country`",
        ),
        ("[stores.f-droid]\nregion = 'cn'", "unknown field `region`"),
    ] {
        let message = invalid_config(load(text, NO_ENV, ConfigLayer::default()));
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}
