use apkhaul_core::Error;
use apkhaul_core::resolver::{Outcome, PassedOver};
use serde::Serialize;

use super::{Package, PackageResult, Report};
use crate::output::Text;

#[derive(Serialize)]
struct Unusual {
    passed_over: Vec<PassedOver>,
}

impl Text for Unusual {
    fn lines(&self) -> Vec<String> {
        Vec::new()
    }
}

impl Report for Unusual {
    fn passed_over(&self) -> &[PassedOver] {
        &self.passed_over
    }

    fn warnings(&self) -> Vec<String> {
        vec!["look at it".to_owned()]
    }
}

#[test]
fn a_warning_stays_if_nobody_wants_details() {
    let passed_over = PassedOver {
        source: "first".to_owned(),
        outcome: Outcome::Failed,
        error: Error::BlockedByAntiBot,
    };
    let package = Package {
        request: "org.example.app".to_owned(),
        result: PackageResult::Ok(Unusual {
            passed_over: vec![passed_over],
        }),
    };
    let warning = "org.example.app: look at it".to_owned();
    let note = "org.example.app: passed over first (failed: blocked by anti bot)".to_owned();

    assert_eq!(package.messages(true), [("warning", warning.clone())]);
    assert_eq!(
        package.messages(false),
        [("note", note), ("warning", warning)]
    );
}
