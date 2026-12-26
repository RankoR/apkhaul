use apkhaul_core::model::{Abi, ResolveQuery, VersionQuery};
use apkhaul_core::resolver::SignerPolicy;
use clap::Parser;

use super::{Cli, Command, DownloadArgs};

fn download(args: &[&str]) -> DownloadArgs {
    let cli = Cli::try_parse_from([&["apkhaul", "download"], args].concat()).unwrap();
    let Command::Download(args) = cli.command else {
        panic!("it is another command");
    };
    *args
}

/// What a store is asked for if this is the command line.
fn query(args: &[&str]) -> ResolveQuery {
    let args = download(args);
    let packages = args.packages().unwrap();
    args.search.query(&packages[0])
}

#[test]
fn the_device_and_the_place_get_into_the_query() {
    let options = [
        "org.example.app@code:7",
        "--abi=x86,arm64-v8a",
        "--target-sdk=30",
        "--locale=de-CH",
        "--region=CH",
    ];

    assert_eq!(
        query(&options),
        ResolveQuery {
            version: VersionQuery::VersionCode(7),
            abis: vec![Abi::X86, Abi::Arm64V8a],
            target_sdk: Some(30),
            all_variants: false,
            locale: Some("de-CH".to_owned()),
            region: Some("CH".to_owned()),
        }
    );
    assert_eq!(query(&["org.example.app"]), ResolveQuery::default());
}

#[test]
fn options_decide_about_signers_that_google_play_does_not_show() {
    for (option, policy) in [
        (&[][..], SignerPolicy::RefuseOther),
        (&["--require-known-signer"], SignerPolicy::RequireKnown),
        (&["--ignore-signer-mismatch"], SignerPolicy::AcceptAny),
    ] {
        let args = download(&[&["org.example.app"], option].concat());
        assert_eq!(args.signer_policy(), policy);
    }
}
