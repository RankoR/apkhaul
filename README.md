# apkhaul

apkhaul downloads free Android packages by their package ID. It asks one store after another, takes the package from the first one that has it, and checks every file before it puts it in its place. It is a command-line program and a Rust library, `apkhaul-core`.

It knows F-Droid and other F-Droid repositories, Google Play, Samsung Galaxy Store, Xiaomi GetApps, Aptoide, APKPure, TapTap, Tencent MyApp, and Uptodown. [Stores](https://github.com/RankoR/apkhaul/blob/main/docs/stores.md) says what each of them can do and how far it is trusted.

```console
$ apkhaul download org.fdroid.fdroid
org.fdroid.fdroid: from f-droid (verified_official), version 2.0.3
  version code 2000053, arm64-v8a, armeabi-v7a, x86, x86_64, signed by sha256:43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab
  ./org.fdroid.fdroid-2.0.3-2000053-arm64-v8a+armeabi-v7a+x86+x86_64-f-droid.apk
```

## Installation

### Archives

Each [release](https://github.com/RankoR/apkhaul/releases) has an archive for these systems:

| System | Archive |
| --- | --- |
| Linux with glibc 2.34 or newer, such as Debian 12, Ubuntu 22.04, or RHEL 9 | `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` |
| Any other Linux on x86_64 | `x86_64-unknown-linux-musl` |
| macOS on Apple silicon | `aarch64-apple-darwin` |
| Windows | `x86_64-pc-windows-msvc` |

Unpack it and put `apkhaul` into a directory in your `PATH`. On Linux, it needs the CA certificates of the system, which are usually in the package `ca-certificates`. macOS may refuse to start it, because Apple hasn't notarized it. `xattr -d com.apple.quarantine apkhaul` allows it.

With the [GitHub CLI](https://cli.github.com), you can check that an archive was built from this repository:

```sh
gh attestation verify apkhaul-*.tar.gz --repo RankoR/apkhaul
```

`SHA256SUMS` only shows that a download is complete.

### Docker

```sh
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/data" -v apkhaul-cache:/cache \
  ghcr.io/rankor/apkhaul download org.fdroid.fdroid
```

Downloads go to `/data`, and `/cache` keeps the indexes of the F-Droid repositories and the local list of signers for the next run. A configuration file belongs at `/config/apkhaul/config.toml`. The image has a tag for each version, `latest` for the newest release, and `edge` for the current state of `main`.

### From source

This needs Rust 1.89 or newer and a C compiler:

```sh
cargo install --locked apkhaul
```

The library is the crate [`apkhaul-core`](https://docs.rs/apkhaul-core).

For the current state of `main`, clone the repository:

```sh
git clone https://github.com/RankoR/apkhaul
cargo install --locked --path apkhaul/crates/apkhaul-cli
```

`cargo install --git` doesn't work, because the repository uses SHA-256 for its Git objects and cargo doesn't support that. The same goes for a Git dependency on `apkhaul-core`.

## Usage

```sh
# The package ID of an app, by its name
apkhaul search firefox

# A certain version, by its versionName or its versionCode
apkhaul download org.fdroid.fdroid@2.0.2
apkhaul download org.fdroid.fdroid@code:2000052

# A build for one of these ABIs, the first one if possible
apkhaul download org.fdroid.fdroid --abi arm64-v8a,armeabi-v7a

# Only from these stores, in this order
apkhaul download org.fdroid.fdroid --sources izzyondroid,f-droid

# Many packages, with a directory for each
apkhaul download --batch packages.toml --output-dir apks \
  --filename-template '{package}/{version_name}-{version_code}-{abi}-{source}'

# The versions in all stores that can list them
apkhaul versions org.fdroid.fdroid

# The stores, and which of them are asked
apkhaul sources

# Get a list of signers, so that fewer apps have to be looked up on Google Play
apkhaul signers update

# What a file is, and who signed it
apkhaul verify app.apk
```

`apkhaul help download` explains all options. If a download is interrupted, the next run continues it. Existing files stay as they are unless you add `--overwrite`.

[Configuration](https://github.com/RankoR/apkhaul/blob/main/docs/config.md) describes the configuration file and the environment variables, and also lists of packages, names of files, JSON output, and exit codes.

### Search

A download needs a package ID. `search` finds it on Google Play, without an account:

```console
$ apkhaul search firefox --limit 3
PACKAGE                   INSTALLS      TITLE                           DEVELOPER
org.mozilla.firefox       500,000,000+  Firefox Fast & Private Browser  Mozilla
org.mozilla.focus         10,000,000+   Firefox Focus: No Fuss Browser  Mozilla
org.mozilla.firefox_beta  10,000,000+   Firefox Beta for Testers        Mozilla
```

- The order is that of Google Play. The first result is often another app than the one you meant, so compare the title and the developer. apkhaul never chooses one for you.
- Only free apps are shown. If the app you meant isn't free, you see only others, even with a similar name.
- `--region` and `--locale` choose the country and the language. The default is English in the USA, and an app that isn't available there may be missing.
- Apps that are only in other stores aren't found.

Scripts and AI agents should use `--format json`. [JSON](https://github.com/RankoR/apkhaul/blob/main/docs/config.md#json) describes the fields, and [exit codes](https://github.com/RankoR/apkhaul/blob/main/docs/config.md#exit-codes) says how to tell an empty result from a failure.

### Stores that need your consent

- `apkpure`, `tencent-myapp`, and `taptap` don't show where their files come from. They are used only with `--allow-untrusted`.
- `google-play` needs a Google account. Its section in [Stores](https://github.com/RankoR/apkhaul/blob/main/docs/stores.md#google-play) says how to set it up.
- `microg` and `uptodown` are used only if you name them in `--sources` or the option `sources`, `uptodown` also only with `--allow-untrusted`. [Stores](https://github.com/RankoR/apkhaul/blob/main/docs/stores.md#order) says why.

## What is checked

A file from any store has to pass these checks. Otherwise, it is removed, and the next store is asked:

- It has the size and the checksum that the store names, as far as it names them.
- Every APK has a valid signature.
- The signer is one that Google Play shows for the app, unless you name the signer or the store vouches for it.
- The package ID and the `versionCode` are what you asked for and what the store named.
- If you asked for a `versionName`, the package has it. If only the store calls the version so, a warning says that. If you asked for none, it isn't compared: the name of the file has the `versionName` of the store, and the output has that of the package.
- With `--abi`, the package runs on one of these ABIs. Nothing else is checked about them: the name of the file has the ABIs that the store names, and the output has those of the package.

A valid signature shows that nobody has changed the APK since it was signed, not who signed it. What shows that depends on the store:

- F-Droid repositories sign a list with the checksums of all files, and apkhaul verifies that.
- For the other stores, apkhaul asks Google Play, which shows the signers of each app. This needs no account. A package from another signer is refused. If Google Play doesn't have the app or can't be asked, the package is accepted, and the output says that nothing confirms the signer. You rely on what the store says then.

`--require-known-signer` refuses a package if nothing confirms the signer. `--ignore-signer-mismatch` accepts another signer than Google Play shows, for example if a developer signs an app with another key for each store. `--min-trust verified_official` leaves out all stores except the F-Droid repositories.

Google learns from this which apps you download elsewhere. `apkhaul signers update` downloads a [signed list](https://github.com/RankoR/apkhaul/blob/main/docs/stores.md#local-list) of the signers of about 600,000 apps. With it, Google Play is asked only about apps that the list doesn't have, or has with another signer. If there is a list, `apkhaul download` looks for a newer one on GitHub once a week. The [options](https://github.com/RankoR/apkhaul/blob/main/docs/config.md#options) `signers.google_play` and `signers.auto_update` turn these requests off.

If you know the signer, you need neither the store nor Google Play for it. A package from anybody else is refused:

```sh
# The same signer as that of a file you trust, for example for an update
apkhaul download org.fdroid.fdroid --match-signer installed.apk

# SHA-256 of the certificate, for example from the website of the developer
apkhaul download org.fdroid.fdroid \
  --expected-signer 43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab
```

These things are not checked:

- Expansion files (OBB), `.dm` files, and everything in an XAPK besides its APKs have no signature. Not even the right signer says anything about them. The output marks such files.
- A store can offer an outdated version. The signer is the same then, so this doesn't show it.
- apkhaul doesn't look for malware.

## Disclaimer

This tool is intended for free apps, archival, security research, and compatibility testing. It does not solve CAPTCHAs or bypass DRM or payment. For some stores, it sends the same requests as their own apps. You are responsible for complying with the Terms of Service of each store you use.

The terms of Uptodown forbid downloads by programs like this one, which also registers made-up devices there to see the list of versions. You use this store at your own risk.

To report a vulnerability, or to ask for a change as the operator of a store, see [Security](https://github.com/RankoR/apkhaul/blob/main/SECURITY.md).

## License

Licensed under the Apache License, Version 2.0 ([LICENSE](LICENSE)). A few values come from other projects, see [THIRD_PARTY_LICENSES.md](https://github.com/RankoR/apkhaul/blob/main/crates/apkhaul-core/THIRD_PARTY_LICENSES.md).
