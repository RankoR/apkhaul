# Stores

| ID | Store | Trust level | Lists versions | Older versions |
| --- | --- | --- | --- | --- |
| [`f-droid`, `izzyondroid`, `guardianproject`, `microg`](#f-droid-repositories) | F-Droid and other repositories | `verified_official` | yes | yes |
| [`google-play`](#google-play) | Google Play | `official_store` | no | by `versionCode` |
| [`galaxy-store`](#galaxy-store) | Samsung Galaxy Store | `official_store` | no | no |
| [`xiaomi-getapps`](#xiaomi-getapps) | Xiaomi GetApps | `official_store` in China, else `third_party_trusted` | no | in China, by `versionCode` |
| [`aptoide`](#aptoide) | Aptoide | `third_party_trusted` or `third_party_untrusted` | yes | yes |
| [`apkpure`](#apkpure) | APKPure | `third_party_untrusted` | yes | yes |
| [`taptap`](#taptap) | TapTap | `third_party_untrusted` | no | no |
| [`tencent-myapp`](#tencent-myapp) | Tencent MyApp | `third_party_untrusted` | no | no |
| [`uptodown`](#uptodown) | Uptodown | `third_party_untrusted` | yes | yes |

The country and the language in the request are those of `--region` and `--locale`. `apkhaul sources` shows with `@NAME` and `@code:N` how a version can be requested. If a store has no older versions, that finds only the current one.

A store is passed over if it can't do what an option asks for:

- `--region`: `google-play`, `galaxy-store`, `apkpure`, `tencent-myapp`, and `uptodown`,
- `--locale`: `aptoide`,
- `--all-variants`: `google-play`, `galaxy-store`, and `xiaomi-getapps`.

Only Google Play needs an account. Except for the F-Droid repositories, the stores have no public API: apkhaul sends the requests that their apps or websites send, and each of them can stop working any day. If a store answers with a CAPTCHA or another anti-bot page, apkhaul reports that it is blocked and doesn't try to get around it. Only for the [website of Google Play](#google-play), it reports a rate limit instead.

## Order

A download takes the first store that has the package and whose files pass all checks, even if a later one has a newer version. Without `--sources` and the option [`sources`](config.md#options), the order is:

1. `f-droid`, `izzyondroid`, and `guardianproject`,
2. the F-Droid repositories that you added, by their IDs,
3. `galaxy-store`,
4. `aptoide`,
5. `google-play`, if a token is configured,
6. `xiaomi-getapps`,
7. `apkpure`, `tencent-myapp`, and `taptap`, which need `--allow-untrusted`.

Two stores are asked only if you name them in `--sources` or the option `sources`:

- `microg`, because it has packages with the names of Google's own, such as `com.google.android.gms`, but signed with another key,
- `uptodown`, because of its [terms](#uptodown). It needs `--allow-untrusted` too.

`apkhaul sources` shows what applies with your configuration. `apkhaul versions` asks the same stores, but all at once, and shows the versions of untrusted ones too.

## Trust levels

The level says how sure it is that a file is what the developer published:

- `verified_official`: the store signs a list with the checksums of all files, and apkhaul verifies both.
- `official_store`: developers publish there themselves, but there is no signed list to check against.
- `third_party_trusted`: a third-party store that is known to check what is uploaded.
- `third_party_untrusted`: a store that anyone can upload to, or that doesn't show whether it checks anything.

A download accepts `third_party_trusted` and higher. `--min-trust` sets another limit: `--min-trust verified_official` accepts only signed lists, and `--allow-untrusted` accepts everything. There is no option for it in the configuration file, and to name a store in `--sources` doesn't make it more trusted.

A checksum that a store names itself shows that the download is complete, not that the file is genuine.

## Signers

The trust level says how a store gets its files. Whether the right developer has signed a file is another question, and a match with Google Play doesn't raise the level.

F-Droid repositories and `google-play` vouch for the signer of a package themselves. Most apps on F-Droid have another signer than on Google Play, because F-Droid builds and signs them itself. For all other stores, apkhaul asks Google Play for the signers while it downloads the files:

- One of them is enough. Google Play shows the oldest key of an app whose developer has changed it. The package then has to prove that the new key replaces the old one.
- If the app isn't available in the USA, apkhaul also asks for Germany and India before it takes the signer for unknown.
- The requests are those of the website, without an account. They don't depend on `--sources` or on whether `google-play` is configured.
- The requests for one app take no longer than the two [timeouts](config.md#options) together. If they took ten seconds or more to fail, the next four apps get only ten seconds each, unless Google answers again.
- Where Google is blocked, every package waits for that. [`signers.google_play`](config.md#options) turns the lookup off. Without a local list, `--require-known-signer` then accepts only packages from stores that vouch for the signer.

### Local list

[android-app-signers](https://github.com/RankoR/android-app-signers) publishes a signed list of the signers that Google Play has shown for about 600,000 apps. `apkhaul signers update` downloads it, about 30 MB. From then on, apkhaul looks there first:

- If the list has the signer of the package, Google isn't asked and learns nothing.
- If the list doesn't have the app or has another signer for it, Google Play is asked. An app can be new, or can have changed since. If Google Play can't be asked or doesn't have the app anymore, the signer in the list still counts, and a package with another one is refused.

The list is the file `apkhaul/signers.bin` in `%APPDATA%` on Windows, and in `$XDG_DATA_HOME` or `~/.local/share` on other systems. Its signature is checked each time. A damaged list is an error, because without it a wrong signer could go unnoticed. `apkhaul signers update` replaces it, and if you delete it, apkhaul does without.

A new list is published each week. `apkhaul signers update` asks GitHub for the beginning of the newest one, and downloads it only if it is newer than yours. It has to be signed with the key that is built into apkhaul, and an older one is refused. The request says nothing about your apps. It uses the shared [proxy and timeouts](config.md#options).

If you have a list, `apkhaul download` does the same once a week while it downloads your packages, and uses the new list from the next run on. If you use apkhaul often, your list is therefore at most about two weeks old, unless no new one was published. `apkhaul signers update` says when it was built. If the update fails or isn't complete 30 seconds after your packages, a warning says why, and the old list stays in use. A run on another day tries it again and continues the download. [`signers.auto_update`](config.md#options) turns this off. The time of the last check is kept as the modification time of the file, so if apkhaul may not write to it, every run looks for a new list.

### Expected signer

An expected signer replaces the lookup, and so does `expected_signer` in a [list of packages](config.md#lists-of-packages).

## F-Droid repositories

Level `verified_official`. The index of a repository is signed, and it has the SHA-256 of every APK. apkhaul knows the certificates of these repositories:

| ID | Address |
| --- | --- |
| `f-droid` | <https://f-droid.org/repo> |
| `izzyondroid` | <https://apt.izzysoft.de/fdroid/repo> |
| `guardianproject` | <https://guardianproject.info/fdroid/repo> |
| `microg` | <https://microg.org/fdroid/repo> |

You can [add others](config.md#f-droid-repositories), and mirrors, which are used if the main address fails or has an older index than before.

The latest version is the one that F-Droid's own client offers for a new installation. To get a beta, request its version. The language and the country make no difference.

## Google Play

Level `official_store`. Only free apps are supported.

`apkhaul search` and the lookup of [signers](#signers) only read the website, which needs no account. They have the proxy and the interval of this store, whether it is configured or not. A search tells Google the name that you look for. If Google wants a CAPTCHA to be solved, apkhaul reports a rate limit, because it can't tell the two apart there.

A download needs a Google account, which takes part in every request, so consider one that you use for nothing else. To get a token for it:

1. Open <https://accounts.google.com/EmbeddedSetup> in a browser, sign in, and copy the value of the cookie `oauth_token`. It works only once.
2. Run `apkhaul auth google-play <email>` and paste the value. The command prints an AAS token.
3. Set the variables `GOOGLE_EMAIL` and `GOOGLE_AAS_TOKEN`, or the [options](config.md#options) `email` and `aas_token`.

The AAS token gives access to the account and stays valid, so keep it secret. An auth token without an email works too, but only for a short time.

Each app you download is added to the library of the account, as an installation would do. If the account has never accepted the terms of service of Google Play, do that in its app or set `accept_tos`.

apkhaul registers a virtual device in each run, and Google decides by this device and the account what it offers. A package that doesn't fit the device is an error. Built-in devices are `px_6a`, `px_9a`, and `emulator_x86_64`.

- An older version can only be requested by its `versionCode`.
- The country is that of the account.
- Packages can consist of split APKs and expansion files (OBB).

## Galaxy Store

Level `official_store`. Without an account, which apkhaul doesn't support, the store offers most apps from Samsung and few others. For the rest it says nothing, so an app from its website may count as not found. It names no checksum, only the size.

The store chooses the build for a phone, by default a German one from Samsung with the newest Android version. The options `device`, `sdk`, `mcc`, `mnc`, `csc`, and `arch` [describe another one](config.md#options). They are also the only way to choose a country. Only the newest version for this phone is available.

## Xiaomi GetApps

Xiaomi runs one store for mainland China and one for about 110 other countries, with different apps. `--region CN` chooses the first one and any other country the second one. Without `--region`, the option `region` decides: `cn`, the default, or `global`, which asks for Indonesia.

The level is `official_store` for China, because that store names the publisher of each app, and `third_party_trusted` for the other one, which doesn't always do that. The checksums are MD5.

- The store offers one version for a device. In China, a `versionCode` also finds older versions.
- If the store holds back its newest version without a reason, you get an older one with a warning.
- Packages with expansion files aren't supported.

## Aptoide

Anyone can upload packages under any name. What the store ranks as `TRUSTED` is `third_party_trusted`: it found the same app on Google Play or knows the signer. Everything else is `third_party_untrusted`, both real apps with a signer that the store doesn't know and fakes. The checksums are MD5. Even trusted versions of one app can have different signers.

- The latest version is the one that the store prefers for the device: trusted uploads come first, even if an untrusted one is newer.
- The list of versions can be incomplete. A missing version may still be found by its `versionCode`.
- The country can be chosen, the language can't.

## APKPure

Level `third_party_untrusted`: nothing shows whether a file is what the developer published. The store names the SHA-1.

- The store doesn't say which ABIs a build has, so apkhaul looks into the remote files. After 48 files it gives up. The list of versions relies on what the store says instead.
- The country can't be chosen.

## TapTap

Level `third_party_untrusted`: the store reviews its games, but some are signed with a debug certificate, which says nothing about their origin. The checksums are MD5.

There is one store for China and one for other countries, with different games. `--region CN` chooses the first one and any other country the second one, which is always asked as from the United States. Without `--region`, the option `region` decides: `global`, the default, or `cn`.

- Only the current version is available.
- A game that isn't free, can only be pre-registered, or has no file at the store is an error.
- The terms of the store may not allow access by other programs.

## Tencent MyApp

Level `third_party_untrusted`: the store also has apps that somebody else published and signed. It names the SHA-256.

- Only the latest version is available, as one APK for all devices.
- The country can't be chosen. The store is for China.

## Uptodown

> **The terms of this store forbid what apkhaul does there.** Its [terms of use](https://en.uptodown.com/aboutus/services) of May 2026 forbid getting its contents in any other way than the regular or an expressly authorized one, and also reverse engineering of the app and data mining. The store hasn't authorized apkhaul. You use it at your own risk, and apkhaul shows a warning about that.

Level `third_party_untrusted`: the store says that it checks every file, but nothing shows that from the outside. It names the SHA-256.

The store shows its files only to registered devices, so apkhaul registers made-up ones. Their identifiers come from a random secret in the [cache](config.md#cache), by which the store can recognize your installation. Deleting the cache makes new ones.

- The list of versions can be incomplete. It lacks mainly files from before 2022.
- The country can't be chosen.
- An app that isn't free, or that the store only links to, is an error.
