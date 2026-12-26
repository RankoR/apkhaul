use super::super::Repository;
use crate::Error;
use crate::config::Config;
use crate::model::DownloadUrl;
use crate::tests::server::config;

fn url(url: &str) -> DownloadUrl {
    DownloadUrl::parse(url).unwrap()
}

fn invalid<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::InvalidConfig(message)) => message,
        other => panic!("expected InvalidConfig, got {other:?}"),
    }
}

#[test]
fn built_in_repositories_are_known() {
    let all = Repository::all(&Config::default()).unwrap();
    let found: Vec<_> = all
        .iter()
        .map(|r| {
            (
                r.id(),
                r.addresses().0.expose().as_str(),
                r.fingerprint().to_string(),
            )
        })
        .collect();
    let expected = [
        (
            "f-droid",
            "https://f-droid.org/repo",
            "sha256:43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab",
        ),
        (
            "izzyondroid",
            "https://apt.izzysoft.de/fdroid/repo",
            "sha256:3bf0d6abfeae2f401707b6d966be743bf0eee49c2561b9ba39073711f628937a",
        ),
        (
            "guardianproject",
            "https://guardianproject.info/fdroid/repo",
            "sha256:b7c2eefd8dac7806af67dfcd92eb18126bc08312a7f2d6f3862e46013c7a6135",
        ),
        (
            "microg",
            "https://microg.org/fdroid/repo",
            "sha256:9bd06727e62796c0130eb6dab39b73157451582cbd138e86c468acc395d14165",
        ),
    ];
    assert_eq!(
        found,
        expected.map(|(id, url, key)| (id, url, key.to_owned()))
    );
    assert!(
        all.iter()
            .all(|r| Repository::built_in(r.id()).as_ref() == Some(r))
    );
    assert_eq!(Repository::built_in("mine"), None);
}

#[test]
fn only_an_address_from_the_configuration_can_need_an_account() {
    let explain = |repository: &Repository, address: &DownloadUrl, status| {
        let message = "refused".to_owned();
        let (status, source) = (Some(status), None);
        repository.explain(
            address,
            Error::Http {
                status,
                message,
                source,
            },
        )
    };
    for repository in Repository::all(&config("")).unwrap() {
        let error = explain(&repository, repository.addresses().0, 401);
        assert!(
            matches!(
                error,
                Error::Http {
                    status: Some(401),
                    ..
                }
            ),
            "{error:?}"
        );
        for address in [
            "https://user:secret@f-droid.org/repo",
            "https://example.org/repo",
        ] {
            let error = explain(&repository, &url(address), 401);
            assert!(matches!(error, Error::AuthRequired(_)), "{error:?}");
            assert!(!error.to_string().contains("secret"), "{error}");
            let error = explain(&repository, &url(address), 403);
            assert!(
                matches!(
                    error,
                    Error::Http {
                        status: Some(403),
                        ..
                    }
                ),
                "{error:?}"
            );
        }
    }
}

#[test]
fn fingerprint_may_be_written_in_groups() {
    let plain = "0123456789abcdef".repeat(4);
    let expected = Repository::new("mine", url("https://example.org/repo"), &plain).unwrap();
    let pairs: Vec<_> = (0..32)
        .map(|n| plain[2 * n..][..2].to_uppercase())
        .collect();
    for separator in [":", " "] {
        let grouped = pairs.join(separator);
        let found = Repository::new("mine", url("https://example.org/repo"), &grouped);
        assert_eq!(found.unwrap(), expected);
    }
    for wrong in [
        "",
        "00",
        &plain[1..],
        &format!("{plain}00"),
        &"x".repeat(64),
    ] {
        let message = invalid(Repository::new(
            "mine",
            url("https://example.org/repo"),
            wrong,
        ));
        assert!(message.contains("fingerprint"), "{message}");
    }
}

#[test]
fn malformed_id_and_address_are_rejected() {
    let key = "00".repeat(32);
    for id in ["", "a/b", "..", "Mine", "a b", "ü"] {
        invalid(Repository::new(id, url("https://example.org/repo"), &key));
    }
    let mine = Repository::new("mine-2", url("https://example.org/repo"), &key).unwrap();
    for address in [
        "https://example.org/repo?fingerprint=secret",
        "https://example.org/repo#secret",
    ] {
        let message = invalid(Repository::new("mine", url(address), &key));
        assert!(!message.contains("secret"), "{message}");
        invalid(mine.clone().with_mirrors(vec![url(address)]));
    }
}

#[test]
fn configuration_adds_repositories_and_changes_built_in_ones() {
    let config = config(&format!(
        "
        [repositories.mine]
        url = 'https://user:secret@example.org/repo'
        fingerprint = '{}'
        mirrors = ['https://mirror.example/repo']

        [repositories.izzyondroid]
        url = 'https://izzy.example/repo'
        mirrors = ['https://one.example/repo', 'https://two.example/repo']
        ",
        "aa".repeat(32)
    ));
    let all = Repository::all(&config).unwrap();
    let ids: Vec<_> = all.iter().map(Repository::id).collect();
    assert_eq!(
        ids,
        [
            "f-droid",
            "izzyondroid",
            "guardianproject",
            "microg",
            "mine"
        ]
    );

    let izzy = &all[1];
    let (address, mirrors) = izzy.addresses();
    assert_eq!(*address, url("https://izzy.example/repo"));
    assert_eq!(
        mirrors,
        [
            url("https://one.example/repo"),
            url("https://two.example/repo")
        ]
    );
    let built_in = Repository::built_in("izzyondroid").unwrap();
    assert_eq!(izzy.fingerprint(), built_in.fingerprint());

    let mine = &all[4];
    assert_eq!(mine.addresses().1, [url("https://mirror.example/repo")]);
    assert_eq!(
        mine.fingerprint().to_string(),
        format!("sha256:{}", "aa".repeat(32))
    );
    let shown = format!(
        "{mine:?} {config:?} {}",
        serde_json::to_string(&config).unwrap()
    );
    assert!(!shown.contains("secret"), "{shown}");
}

#[test]
fn incomplete_or_forbidden_options_are_rejected() {
    let key = "aa".repeat(32);
    for (text, expected) in [
        (
            "[repositories.mine]\nurl = 'https://example.org/repo'".to_owned(),
            "\"mine\"",
        ),
        (
            format!("[repositories.mine]\nfingerprint = '{key}'"),
            "\"mine\"",
        ),
        // Whoever can change the key can replace every package.
        (
            format!("[repositories.f-droid]\nfingerprint = '{key}'"),
            "can't be changed",
        ),
        (
            "[repositories.f-droid]\nurl = 'https://example.org/?a'".to_owned(),
            "query",
        ),
        (
            "[repositories.f-droid]\nmirrors = ['https://example.org/?a']".to_owned(),
            "query",
        ),
    ] {
        let message = invalid(Repository::all(&config(&text)));
        assert!(message.contains(expected), "{message}");
    }
}
