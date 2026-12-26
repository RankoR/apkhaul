use std::time::{Duration, UNIX_EPOCH};

use apkhaul_core::signers::ListUpdate;

use crate::output::Text;

#[test]
fn people_see_how_old_the_list_is_and_where() {
    let update = ListUpdate {
        path: "data/signers.bin".into(),
        built: UNIX_EPOCH + Duration::from_secs(1_798_303_186),
        apps: 3,
        is_new: true,
    };
    let details = "3 apps, built on Sat, 26 Dec 2026 16:39:46 GMT";

    assert_eq!(
        update.lines(),
        [
            format!("downloaded a new list of signers: {details}"),
            "  data/signers.bin".to_owned()
        ]
    );
    let update = ListUpdate {
        is_new: false,
        ..update
    };
    assert_eq!(
        update.lines()[0],
        format!("the list of signers is the newest one: {details}")
    );
}
