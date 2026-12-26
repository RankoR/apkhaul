# Security

## Reporting a vulnerability

Please [report it privately](https://github.com/RankoR/apkhaul/security/advisories/new) on GitHub instead of opening an issue. Say which version you use, how to reproduce the problem, and what an attacker gains. Leave out real tokens, cookies, and signed URLs.

These are vulnerabilities, for example:

- a file gets its final name although a checksum, the signature, the signer, or the package ID doesn't match,
- a store can write files outside the output directory, or crash the program or fill the memory with a malformed answer,
- a token, a proxy password, or a signed URL appears in the output, a log, or an error message, except for the token that `apkhaul auth google-play` prints as its result,
- a request ignores the configured proxy.

It is not one that a store with a low [trust level](docs/stores.md#trust-levels) delivers a modified app. Such stores are used only if you allow it.

## Supported versions

Only the latest release gets fixes.

## For operators of stores

If you run one of the stores and want its adapter to be changed or removed, please [open an issue](https://github.com/RankoR/apkhaul/issues/new). Say which store it is, what should change, and how we can see that you speak for it. Issues are public.
