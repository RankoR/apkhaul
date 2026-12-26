use super::{SignerList, SignerSource, open};
use crate::tests::server::config;
use crate::tests::signer_list::{list, public_key};

#[test]
fn local_list_is_asked_before_google_play() {
    let sources = |options: &str, list| -> Vec<_> {
        let lookups = open(&config(options), list).unwrap();
        lookups.iter().map(|lookup| lookup.source()).collect()
    };
    let list = || Some(SignerList::parse(list(5, &[]), public_key()).unwrap());
    let off = "signers.google_play = false";

    assert_eq!(
        sources("", list()),
        [SignerSource::LocalList, SignerSource::GooglePlay]
    );
    assert_eq!(sources("", None), [SignerSource::GooglePlay]);
    assert_eq!(sources(off, list()), [SignerSource::LocalList]);
    assert!(sources(off, None).is_empty());
}
