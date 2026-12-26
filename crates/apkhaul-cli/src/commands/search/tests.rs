use apkhaul_core::search::FoundApp;

use super::Found;
use crate::output::{Exit, Text, json};

fn app(package: &str, title: &str, developer: Option<&str>, installs: Option<u64>) -> FoundApp {
    FoundApp {
        package_id: package.parse().unwrap(),
        title: title.to_owned(),
        developer: developer.map(str::to_owned),
        installs,
    }
}

fn found() -> Found {
    Found {
        results: vec![
            app(
                "org.example.app",
                "An App",
                Some("Example Ltd"),
                Some(1_000_000),
            ),
            app("com.example", "", None, None),
        ],
    }
}

#[test]
fn results_are_a_table_for_people() {
    assert_eq!(
        found().lines(),
        [
            "PACKAGE          INSTALLS    TITLE   DEVELOPER",
            "org.example.app  1,000,000+  An App  Example Ltd",
            "com.example      -           -       -",
        ]
    );
    assert_eq!(found().complaint("app"), None);
    assert_eq!(found().exit(), Exit::Success);
}

#[test]
fn results_are_a_list_in_the_document() {
    assert_eq!(
        json(&found()).unwrap(),
        "{\"results\":[\
         {\"package_id\":\"org.example.app\",\"title\":\"An App\",\
         \"developer\":\"Example Ltd\",\"installs\":1000000},\
         {\"package_id\":\"com.example\",\"title\":\"\",\"developer\":null,\"installs\":null}\
         ]}\n"
    );
}

#[test]
fn nothing_is_an_empty_list_with_another_exit_code() {
    let found = Found {
        results: Vec::new(),
    };

    assert_eq!(found.lines(), [""; 0]);
    assert_eq!(
        found.complaint("app").unwrap(),
        "Google Play has no free app for \"app\""
    );
    assert_eq!(json(&found).unwrap(), "{\"results\":[]}\n");
    assert_eq!(found.exit(), Exit::Rejected);
}
