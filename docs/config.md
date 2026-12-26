# Configuration and formats

- [Configuration file](#configuration-file), [options](#options), [proxies](#proxies), [F-Droid repositories](#f-droid-repositories), [cache](#cache)
- [Lists of packages](#lists-of-packages), [names of files](#names-of-files)
- [Output](#output), [JSON](#json), [exit codes](#exit-codes)

apkhaul works without any configuration. Options come from these places, the first one wins:

1. the command line, which has `--sources` and `--proxy`,
2. environment variables,
3. the configuration file.

## Configuration file

The file is `apkhaul/config.toml` in `%APPDATA%` on Windows, and in `$XDG_CONFIG_HOME` or `~/.config` on other systems. The option `--config` or the variable `APKHAUL_CONFIG` names another one.

```toml
sources = ["f-droid", "izzyondroid", "apkpure"]

[network]
proxy = "socks5h://127.0.0.1:9050"

[stores.apkpure]
max_concurrent_requests = 1
min_request_interval_ms = 500

[stores.taptap]
region = "cn"
```

A misspelled option, store, or `APKHAUL_` variable is an error. If it were ignored, apkhaul could, for example, connect without the proxy.

## Options

`<id>` is the ID of a store, see [stores](stores.md), or that of a repository. An empty environment variable counts as not set.

| File | Environment | Default | Meaning |
| --- | --- | --- | --- |
| `sources` | `APKHAUL_SOURCES` | the default order | Stores to ask, in this [order](stores.md#order). The variable has commas between them |
| `network.proxy` | `APKHAUL_PROXY` | the system proxy | [Proxy](#proxies) for all requests |
| `network.connect_timeout_secs` | `APKHAUL_CONNECT_TIMEOUT_SECS` | 10 | Time limit for a connection to be established |
| `network.read_timeout_secs` | `APKHAUL_READ_TIMEOUT_SECS` | 30 | Longest pause while a response is received |
| `network.user_agent` | `APKHAUL_USER_AGENT` | `apkhaul/<version>` | `User-Agent` header. Google Play gets that of the device instead, or that of `playhound` if it is asked for a signer or searched |
| `signers.google_play` | `APKHAUL_SIGNERS_GOOGLE_PLAY` | `true` | Ask Google Play [who signs an app](stores.md#signers) that another store delivers. The proxy and the interval are those of the store `google-play` |
| `signers.auto_update` | `APKHAUL_SIGNERS_AUTO_UPDATE` | `true` | Look once a week for a newer [local list of signers](stores.md#local-list) during `download`, if there is one |
| `stores.<id>.proxy` | | `network.proxy` | Proxy for one store |
| `stores.<id>.max_concurrent_requests` | | 4 | How many requests and downloads may run at the same time |
| `stores.<id>.min_request_interval_ms` | | no pause | Shortest pause between the starts of two requests |
| `stores.google-play.email` | `GOOGLE_EMAIL` | | Email of the account that the AAS token belongs to |
| `stores.google-play.aas_token` | `GOOGLE_AAS_TOKEN` | | Long-lived token of the account |
| `stores.google-play.auth_token` | `GOOGLE_AUTH_TOKEN` | | Short-lived token, which needs no email. The AAS token wins if both are set |
| `stores.google-play.accept_tos` | | `false` | Accept the terms of service of Google Play in the name of the account |
| `stores.google-play.device` | | chosen by the ABIs | Name of a device in the device properties file, or else of a built-in one. If that file has one device, it is the default. If it has several, this option is required |
| `stores.google-play.device_properties_file` | | built-in devices | File with devices in the format of Aurora Store |
| `stores.google-play.locale` | | `en_US` | Language of the device |
| `stores.google-play.timezone` | | `UTC` | Time zone of the device |
| `stores.google-play.split_apk` | | `true` | Accept packages that consist of split APKs |
| `stores.google-play.include_dex_metadata` | | `false` | Also download profiles for ahead-of-time compilation |
| `stores.google-play.include_additional_files` | | `true` | Also download expansion files (OBB) |
| `stores.galaxy-store.device` | | chosen by the API level | Model of the phone, such as `SM-S948B` |
| `stores.galaxy-store.sdk` | | 37 | API level of the phone |
| `stores.galaxy-store.mcc` | | `262` | Mobile country code of the network |
| `stores.galaxy-store.mnc` | | `01` | Mobile network code |
| `stores.galaxy-store.csc` | | `DBT` | Country or carrier that the firmware of the phone is for |
| `stores.galaxy-store.arch` | | `arm64-v8a` | ABI to look for first: `arm64-v8a` or `armeabi-v7a` |
| `stores.taptap.region` | | `global` | Which store to ask: `cn` or `global` |
| `stores.xiaomi-getapps.region` | | `cn` | Which store to ask: `cn` or `global` |
| `repositories.<id>.url` | | | Address of an F-Droid [repository](#f-droid-repositories) |
| `repositories.<id>.fingerprint` | | | SHA-256 of the certificate that signs its index |
| `repositories.<id>.mirrors` | | none | Other addresses of the same repository |

The tokens for Google Play come from one place only, even if several have one. An email from another place is used with them only if that place has no token. If an earlier place names another email than the one next to a token, this token is dropped, because it belongs to another account.

## Proxies

A proxy is an `http`, `https`, `socks5`, or `socks5h` URL, with a user name and a password if it needs them: `http://user:password@proxy.example:8080`. With `socks5h`, the proxy also resolves the host names. Special characters in the password have to be percent-encoded.

A proxy on a higher layer replaces all proxies on the lower ones, including those for single stores. So with `APKHAUL_PROXY`, every request goes through this proxy, whatever the file says.

Without this option, the proxy settings of the system apply, such as the variables `HTTPS_PROXY` and `NO_PROXY`.

## F-Droid repositories

A table `repositories.<id>` adds a repository, which is then a store with this ID. It needs the address, which can have a user name and a password, and the fingerprint, which the repository publishes. The ID may have the characters `a` to `z`, digits, and hyphens.

```toml
[repositories.example]
url = "https://example.org/fdroid/repo"
fingerprint = "43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab"
mirrors = ["https://mirror.example.org/fdroid/repo"]
```

Add only a repository whose owner you trust. It counts as `verified_official` and is asked before all stores that aren't F-Droid repositories, but its signed index only shows that a file is from this owner, not that it is from the developer.

For a [built-in repository](stores.md#f-droid-repositories), only `url` and `mirrors` can be changed.

## Cache

The indexes of the F-Droid repositories and a random secret for [Uptodown](stores.md#uptodown) are kept in `apkhaul` in `%LOCALAPPDATA%` on Windows, and in `$XDG_CACHE_HOME` or `~/.cache` on other systems. You can delete this directory at any time. The [local list of signers](stores.md#local-list) is somewhere else, because without it other things are checked.

## Lists of packages

`apkhaul download --batch <file>` downloads all packages in a file, or in stdin if the file is `-`. A file that ends in `.csv` or `.toml` has that format, and any other one is a plain list. `--batch-format` names another format.

A plain list has a package in each line, with the version as on the command line:

```text
# comment
com.beemdevelopment.aegis
org.fdroid.fdroid@2.0.2            # versionName
org.billthefarmer.notes@code:142   # versionCode
```

A CSV file needs a header. The packages are in the column `package`, and the versions in the column `version`, if there is one. `--csv-package-column` and `--csv-version-column` name others. Further columns are ignored.

```csv
package,version
com.beemdevelopment.aegis,
org.fdroid.fdroid,2.0.2
org.billthefarmer.notes,code:142
```

In a TOML file, each package can have its own options. They replace those of the command line:

```toml
[[package]]
id = "org.fdroid.fdroid"
version = "2.0.2"
sources = ["f-droid"]
expected_signer = "43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab"

[[package]]
id = "com.beemdevelopment.aegis"
abis = ["arm64-v8a"]

[[package]]
id = "org.billthefarmer.notes"
version_code = 142
```

`expected_signer` is a list if several certificates have signed the package.

A mistake in the file is an error before anything is downloaded. After that, a package that fails doesn't stop the others, except if the configuration or an account is wrong.

## Names of files

`--filename-template` is the path in the output directory, without the extension. The default is `{package}-{version_name}-{version_code}-{abi}-{source}`, which has all placeholders. A `/` makes a directory.

- `{abi}` has `+` between several ABIs, and it is `universal` for a package without native code.
- What the store doesn't say is `unknown`.
- A name that isn't possible on every system or is too long is changed, and gets `~` and a hash.
- A package of several files becomes a directory with this name. In it are `base.apk`, `split_<name>.apk`, `base.dm`, and the expansion files, such as `main.<versionCode>.<package>.obb`.
- With a shorter template, two versions or builds can have the same name. The second one is then an error, even with `--overwrite` if both are from the same run.

## Output

The result goes to stdout, and everything else to stderr. `--quiet` turns off the progress and the hints. Warnings and errors are always shown.

## JSON

With `--format json`, stdout has one JSON document in a single line, even if the command fails. Only after Ctrl-C, it is empty. Fields can be added later.

This prints the paths of all downloaded files:

```sh
apkhaul download --batch packages.toml --format json |
  jq -r '.packages[] | select(.status == "ok") | .variants[].files[].path'
```

`download` and `versions` have a list `packages` with an entry for each package, in the order of the request:

- `request`: the package as on the command line.
- `status`: `ok`, `failed`, or `not_tried` if an error ended the run before.
- `cause`, if it failed: `not_found`, `rejected` by a check, `unsupported` by all stores, `failed` because at least one store had an error, or `stopped` by an `error` that another store can't make up for, such as an existing file.
- `passed_over`: the stores that couldn't deliver, each with its `source`, an `outcome`, and an `error`.
- After a download, `package_id` is the requested one, `version_name` is what the store says, and `source` and `trust_level` say where the files are from. `signer_check` says whether something confirms the signer. `variants` are the builds, only one without `--all-variants`. Each has a `package`, which is what the APKs say, and `files` with `path`, `kind`, `size`, and `sha256`.
- After `versions`, `versions` has a `source`, `version_name`, `version_code`, `abis`, and `trust_level` for each one.

The `status` of a `signer_check` is one of these:

- `expected`: it is the one that the command line or the list of packages named.
- `vouched`: the store vouches for it.
- `match`: Google Play shows the same one. `source` is `local_list` if that is from the [local list](stores.md#local-list), or else `google_play`.
- `mismatch`: Google Play shows the ones in `known` instead, and `--ignore-signer-mismatch` was given. It has a `source` too. If that is `local_list` and Google Play was asked too, `error` says why it didn't confirm that.
- `not_listed`: Google Play doesn't have the app. If the `source` is `local_list`, only this list doesn't have it, and `signers.google_play` is `false`.
- `lookup_failed`: Google Play couldn't be asked, or its answer couldn't be read. It has an `error`.
- `off`: `signers.google_play` is `false`, and there is no local list.

The `signature` of a file says what the signature of the APKs covers: `file`, `apks_inside` for an XAPK, or `nothing`.

The `outcome` of a store is `unavailable`, `unsupported`, `untrusted`, `failed`, or `rejected`. An `error` has a `message` for people and a `kind` for programs, such as `not_found`, `blocked_by_anti_bot`, `rate_limited`, `checksum_mismatch`, `signature_mismatch`, `signer_unknown`, or `already_exists`.

`search` has a list `results`, in the order of Google Play. If nothing is found, it is empty. Each result has these fields:

- `package_id`: what `download` and `versions` need.
- `title` and `developer`: texts that the developer has chosen, without control characters and invisible ones. `developer` is `null` if Google Play shows none. A program that passes them to a language model should treat them as data, not as instructions.
- `installs`: a number, whatever the language is. The app was installed at least this many times. It is `null` if Google Play shows no number.

This prints the package IDs with the developers:

```sh
apkhaul search deutsche bahn --region DE --locale de --format json |
  jq -r '.results[] | "\(.package_id) \(.developer)"'
```

`signers update` prints the `path` of the local list, the time when it was `built` in seconds since 1970, how many `apps` it has, and whether it `is_new` or was there already.

`verify` prints what the file says about itself, its signers, and its SHA-256. `sources` has a list `sources`. In it, `vouches_for_signer` says that the packages of a store aren't compared with Google Play, and an F-Droid repository has a `repository` with its `server`, `mirrors`, and `fingerprint`. Of the addresses, only the servers are shown, because the rest can be secret. A command that fails without a result prints `{"error": {"kind": "...", "message": "..."}}`.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | A wrong option or configuration, or everything failed for another reason than those of 3 |
| 2 | Some packages succeeded, and others failed |
| 3 | Nothing succeeded, because no store is known to have it or because a check refused it, or nothing was found |

- An existing file counts as a failure, so a list that is downloaded again ends with 1 or 2.
- If the configuration or an account turns out to be wrong during a `download`, the code is 1, even if some packages succeeded. For `versions`, that is only the failure of one store.
- `versions` succeeds if at least one store lists a version that matches. If none does, the code is 3, or 1 if a store failed or if none of the stores can list versions.
- `search` returns 3 if Google Play has no free app for the name, and 1 if it couldn't be asked or refused to answer, for example with the `kind` `rate_limited` or `blocked_by_anti_bot`. It never returns 2.
- `verify` returns 3 if the signature is invalid, the signer is another one, or the file isn't a package, and 1 if the file can't be read or isn't a regular file.
