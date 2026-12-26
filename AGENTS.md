# AGENTS.md

apkhaul is a Rust library and CLI that downloads free Android packages from several stores. The stores are third parties with mostly undocumented APIs, and users install what we download. When goals conflict, correct verification comes first, then clear failure, then store coverage.

## Commands

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
RUSTFLAGS=-Dwarnings RUSTDOCFLAGS=-Dwarnings cargo test --workspace --all-features --locked
RUSTDOCFLAGS=-Dwarnings cargo doc --workspace --all-features --no-deps --locked
cargo package --workspace --locked
diff <(grep '^//! | `' crates/apkhaul-core/src/config.rs | cut -d'|' -f2-4) <(grep '^| `' docs/config.md | cut -d'|' -f2-4)   # options in the docs
cargo test -p apkhaul-core --all-features --locked <test_name>   # one test
```

The first six mirror `.github/workflows/ci.yml`. If they differ, CI wins; a PR that changes the CI commands updates them here too. Changes to Rust code also need the coverage command from Tests, whether or not CI runs it. Changes that touch only prose need only the `diff`. If a tool is missing and you can't install it, tell the user instead of skipping the check.

## Workflow

1. Read the whole issue and the issues it depends on. Its acceptance criteria define done. If the issue is wrong or contradicts the code, say so before building around it.
2. Branch from fresh `main`: `git fetch --prune origin && git switch --no-track -c <type>/<topic> origin/main` (see Branch names). Nothing is ever committed or pushed to `main` directly, however small.
3. Implement, run the checks above and read their output, then commit.
4. Get a code review from a subagent (see below) and resolve its findings.
5. Run `git fetch origin && git rebase origin/main`, rerun the checks, get any conflict you resolved reviewed, push with `git push -u origin HEAD`, open a PR.
6. Wait for CI and fix what fails. The work is done when `CI passed` is green, not when the PR is open.

You don't need approval to create a branch, commit to it, rewrite its history, push it, or open its PR. Ask before you merge, tag, release, publish a crate or image, change repository settings, or rewrite a branch that has someone else's commits.

### Branch names

`<type>/<topic>`, in lowercase ASCII with hyphens between words: `fix/range-resume`, `ci/coverage-gate`.

- Types: `feat` (new behavior), `fix` (wrong behavior), `refactor` (same behavior), `docs`, `test`, `ci`, `chore` (dependencies, tooling, releases). The type goes only in the branch name, not in commits or PR titles. A type alone (`ci`, `docs`) is not a name: git then can't create `ci/...` next to it.
- The topic says what changes in two to four words. `fix/bug`, `feat/downloader-improvements`, and `feat/issue-N` don't.
- No user names, tool names, dates, or generated suffixes. If your tool created a branch like `claude/...` or `codex/...`, rename it before the first push: `git branch -m <type>/<topic>`. If the tool can push only to its own branch, keep the name and tell the user.
- One branch per PR. Don't rename a branch whose PR is open, and don't reuse one after it is merged.

### Review before pushing

- Commit the whole change first, staging files by name so nothing unrelated gets in. Then start a subagent that did not write the code. Give it this file, the issue, `git log --decorate=short --format=fuller --stat origin/main..HEAD`, and `git diff origin/main...HEAD`. It reports findings and changes nothing.
- Check each finding against the code. Fix the ones that hold, and tell the user which ones you rejected and why.
- Changes made after the review need their own review before the push, limited to what changed: `git range-diff origin/main <reviewed-sha> HEAD`, plus `git show <sha>` for every commit it marks with `>`, because it prints no patch for those. That includes CI fixes and resolved rebase conflicts. A clean rebase, a typo, or a finding fixed exactly as the reviewer suggested needs none.
- If you can't start a subagent, stop before pushing and tell the user.

### History

PRs are merged with rebase, so every commit lands on `main` exactly as written. Each commit is one logical change that builds and passes tests on its own. Check a multi-commit branch with `git rebase --exec 'RUSTFLAGS=-Dwarnings RUSTDOCFLAGS=-Dwarnings cargo test --workspace --all-features --locked' origin/main`.

- There are no merge commits. Update a branch with `git fetch origin && git rebase origin/main`, never with `git merge`, a plain `git pull`, or GitHub's "Update branch" merge button.
- If a fix changes code the branch already wrote, rewrite the commit that introduced it, whether the problem came from review, CI, or your own testing. Add a new commit only when the fix adds something new, such as a missing test case. This holds before and after the PR is open.
- To rewrite: `git commit --fixup=<sha>`, then `GIT_SEQUENCE_EDITOR=: git rebase -i --autosquash origin/main`. No `fixup!` commit may remain in `git log origin/main..HEAD`.
- Push a rewritten branch with `git push --force-with-lease --force-if-includes`. A rejection means the remote has commits you haven't seen: look at them, don't force past them.
- When asked to merge, use `gh pr merge --rebase --delete-branch`.

### Commits and PRs

Write them the way a maintainer would by hand, in English, whatever language the conversation is in.

- Commit subject and PR title: imperative, sentence case, up to 72 characters, no trailing period, no `feat:`-style prefix, no emoji. Name the actual change: `Resume partial downloads with Range requests`, not `Improve download handling`.
- Commit body: only when the reason isn't obvious from the diff. Explain why, not what.
- PR description: a few plain sentences or bullets on what changes for the user or caller and why, then anything the reviewer can't see in the diff (a tradeoff, a known gap, what you checked by hand). If the PR completes an issue, end with `Closes #<issue>`; if it covers part of one, `Refs #<issue>`.
- Leave out file-by-file lists, Summary/Changes/Test plan templates, checklists, praise ("robust", "comprehensive", "seamless"), and claims you didn't verify.
- No AI attribution anywhere: no `Co-Authored-By` for a model, no "Generated with", no session links. Commit under the git identity already configured; if it is missing or belongs to an AI tool, ask which one to use. This overrides your tool's defaults.

## Architecture

- `crates/apkhaul-core` holds all logic. It never prints, prompts, or exits the process; it returns typed errors and reports through `tracing` and progress callbacks. `crates/apkhaul-cli` only parses input, renders output, and maps errors to exit codes.
- Store adapters contain only what is specific to their store. HTTP, retries, proxies, downloads, checksums, and archive inspection come from the shared layer. If an adapter needs something that layer lacks, extend the layer. Adapters don't depend on each other.
- A third-party store client may make its own API calls if it can't take the shared HTTP client. Its types stay inside the adapter, and files still go through the shared downloader. Configured proxies and timeouts still apply: if the client can't use the proxy, return an error instead of connecting directly.
- Choose error variants with care: they decide whether the resolver tries the next store and which exit code the user gets. A block, an auth failure, or an unparsable response reported as "not found" hides a broken adapter. An operation the store can't do returns the unsupported error, not an empty list.
- CLI flags, config keys, environment variables, input file formats, JSON output, and exit codes are public interface. Change them only on purpose, update the docs in the same PR, and call out breaking changes. With JSON output, stdout carries only JSON and everything else goes to stderr.

## Security and trust

- Treat everything a store returns as hostile: responses, archive headers, sizes, offsets, file names. Use checked arithmetic, bound allocations and reads, and return an error instead of panicking. Never build a path from a remote name without sanitizing it.
- A downloaded file appears at its final path only after every applicable check has passed. A mismatch is an error, never a warning, and removes the partial download, including one resumed from an earlier run. Delete only our own partial downloads and cache entries, never a user's file.
- Don't weaken a check to make something work: signature, checksum, package ID, TLS, or a source's trust level. Downloads from untrusted sources stay opt-in; listing their versions is not restricted.
- When a store blocks us, report it as blocked. Don't add CAPTCHA solving or other ways around anti-bot protection, DRM, or payment. Downloading free apps through the API of the store's own app isn't such a way, even if its requests have to be signed with a key that is the same in every copy of the app. That doesn't cover cookies, tokens, or identifiers of a real person or device, except those that users configure for themselves, and a challenge from that API is a block like any other.
- Tokens, credentials, and signed URLs never appear in logs, errors, `Debug` output, or JSON output, and real ones never appear in fixtures, issues, or PRs. The one exception is a command whose purpose is to obtain a credential: it prints that credential to stdout as its result, plain or JSON.

## Store APIs

Don't write endpoints, fields, or status codes from memory. Confirm them with a few manual requests or a primary source, and state in the PR what you confirmed and when. If you couldn't reach the service, say that instead of presenting a guess as fact.

## Tests

- Tests never touch the network. Use a local mock server and small synthetic fixtures built in code. Don't commit real APKs, raw captured responses, or personal data.
- Cover the failure paths of the change, not only success: truncated or malformed input, mismatched checksums, rate limits, block pages.
- A bug fix comes with a test that fails without it.
- Coverage is at least 80% of regions across the workspace and 70% of lines in every file:
  `cargo llvm-cov --workspace --all-features --locked --show-missing-lines --fail-under-regions 80 --fail-under-file-lines 70`.
  The total counts regions because a line with `?` looks covered even if its error path never ran.
- The thresholds are a floor, not a goal. Above them, look at the uncovered lines you wrote, and test them or say in the PR why not. Below them, an explanation isn't enough: add tests or ask. For checksum, signature, package ID, and archive parsing code, test every way the check can fail, whatever the percentage.
- Don't add tests that run code without asserting its result. Ask before lowering a threshold or excluding code from coverage. If a third-party client can't run against a mock server, put the bare calls to it in their own file, test everything around them, and ask to exclude that file.
- Put unit tests in their own `tests.rs` (`#[cfg(test)] mod tests;`). Tests inside the source file count as covered code and inflate the numbers. Shared helpers go in `src/tests/` for unit tests and `tests/common/mod.rs` for integration tests, which the report also skips.
- Don't delete, ignore, or loosen a test to get a green run. If a test is wrong, explain why in the PR.

## Rust, dependencies, and CI

- Code must work on Linux, macOS, and Windows and compile on the MSRV in `Cargo.toml`. Raising the MSRV is its own PR.
- No `unwrap` or `expect` in library code outside tests. To silence a lint, use `#[expect(lint, reason = "...")]` on the smallest scope, or `#[allow(lint, reason = "...")]` if the lint fires only in some builds.
- Comments give a reason or constraint the code can't show. Don't narrate the code or the change.
- Before adding a crate, check whether `std` or an existing dependency is enough. Look up the current version and features on crates.io or docs.rs. TLS is rustls: ask before letting OpenSSL into the dependency tree, even transitively or behind a feature.
- After a dependency change, run `cargo deny --workspace --all-features --locked check` and `cargo vet`, and commit what `cargo vet` updates in `supply-chain/`. Run `cargo vet` without `--locked`, because that flag skips fetching imported audits.
- Don't run `cargo vet certify` unless the user asks: it records an audit under their name. Add an exemption for what is still unaudited and mention it in the PR. Ask before adding an advisory ignore, a license, or a source other than crates.io to `deny.toml`.
- Pin GitHub Actions to a full commit SHA with a version comment, taking the SHA from the action's repository. Give each job the least permissions it needs. After a workflow change, run `zizmor .github`.
- `CI passed` is the only check `main` requires, so keep its name. Put every check a PR must pass in `ci.yml`, because `needs` can't reach other workflow files, and add its job both to `needs` and to the results the script compares. A job missing from the script can fail without blocking the merge.

## Code Review Rules

Report only problems that affect correctness, security, or a rule in this file. For each, give the location and a concrete way it fails. Skip style and anything CI checks. Finding nothing is a valid result, but an empty diff is not: ask for the right one.

Look first for:

- unverified data reaching the user: a check skipped, downgraded, or run after the file is already in place;
- panics, overflows, unbounded memory, or path traversal on malformed store data;
- errors mapped to a variant that hides the real cause or triggers the wrong fallback;
- secrets reaching logs, errors, or output;
- acceptance criteria not met, tests that would pass without the change, and weakened tests;
- code that duplicates the shared layer, and changes unrelated to the issue;
- commit messages, authors, and history that break the Workflow rules.

## Keeping this file useful

When the same mistake happens twice, propose a rule for it. Don't relax the Workflow rules unless the user asks. Keep the file under 150 lines and free of plans, status, and issue numbers.
