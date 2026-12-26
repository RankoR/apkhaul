# apkhaul

Multi-source Android APK/XAPK downloader (Rust library and CLI).

*Work in progress.*

## Scope

`apkhaul` fetches free Android packages by package ID across multiple stores and repositories without tying downloads to a single source.

Planned sources:
- F-Droid (including third-party repositories such as IzzyOnDroid)
- Google Play
- APKPure
- Aptoide
- Uptodown
- Samsung Galaxy Store
- Tencent MyApp
- Xiaomi GetApps
- TapTap

## Order of the stores

A download takes the first store that has the package and whose files pass all checks. Unless the configuration lists other `sources`, the order is `f-droid`, `izzyondroid`, `guardianproject`, the F-Droid repositories that you added, `galaxy-store`, `aptoide`, `google-play` if a token is configured, `xiaomi-getapps`, `apkpure`, `tencent-myapp`, and `taptap`. Files from the last three don't count as trusted, so they are skipped unless you accept a lower trust level.

Two stores are used only if you name them: `uptodown`, because of its terms (see the disclaimer), and `microg`, because it has packages with the names of Google's own, such as `com.google.android.gms`, but signed with another key.

## Disclaimer

This tool is intended for free apps, archival, security research, and compatibility testing. It does not solve CAPTCHAs or bypass DRM or payment. For some stores, it sends the same requests as their own apps. You are responsible for complying with the Terms of Service of each store you use.

The terms of Uptodown forbid downloads by programs like this one, which also registers made-up devices there to see the list of versions. You use this store at your own risk.

## License

Licensed under the Apache License, Version 2.0 ([LICENSE](LICENSE)). A few values come from other projects, see [THIRD_PARTY_LICENSES.md](crates/apkhaul-core/THIRD_PARTY_LICENSES.md).
