# Contributing

Thanks for your interest in All Internet Download Manager (AIDM).

1. Open or discuss an issue before large changes.
2. Fork the repository and create a branch from `main`.
3. Run the checks locally (see below).
4. Open a pull request against `main` using the template.

## Requirements

- Rust (stable, 1.89 or newer). `rust-toolchain.toml` selects the stable channel with
  `rustfmt` and `clippy`.
- On Linux, the Tauri system libraries. On Debian or Ubuntu: `bash ci/linux-deps.sh`.
- For the browser extension: [bun](https://bun.sh) 1.4 or newer. The project does not use
  Node.js or npm.
- For installers: `cargo install tauri-cli --version "^2" --locked`.

## Local checks

From the repository root:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check        # optional: cargo install cargo-deny
```

In `extension/`:

```sh
bun install --frozen-lockfile
bun run check
bun run test
bun run build
```

Do not set a global `RUSTFLAGS` variable: it replaces the `--cfg reqwest_unstable` flag that
`.cargo/config.toml` sets for HTTP/3. If you need `RUSTFLAGS`, include that flag in it.

Some `aidm-media` integration tests are known to be flaky on Linux. CI retries them and
reports the retry as a warning. Tests marked `#[ignore]` need a real ffmpeg or change the
Windows Registry: read them before running.

## Language

Everything in the repository is in American English (en-US): code comments, documentation,
string literals, error and log messages, tests, commit messages and pull requests.
`README.pt-BR.md` is the Brazilian Portuguese version of the README. The user interface of the
app and of the extension is translated into Brazilian Portuguese (`app/ui/i18n.js` and
`extension/static/_locales/`); new visible text needs both languages. Issues can be opened in
English or Portuguese.

## AI-assisted contributions

Using AI tools is welcome, but it must be declared. Every commit made with the help of an AI
ends with a `Co-authored-by` line naming the product and model, and the pull request
description says which AI was used. The full rule is in [AGENTS.md](AGENTS.md); it applies to
every contributor, whatever tool or personal configuration they use.

## Commit messages and versioning

The project uses [Conventional Commits](https://www.conventionalcommits.org). Type, scope and
description are in English. The
version of each release is computed automatically from the commits since the last tag:

| Commit | Example | Version |
|---|---|---|
| `fix`, `perf`, `refactor`, `docs`, `style`, `test`, `build`, `ci`, `chore`, `revert` | `fix(core): validate Content-Range` | patch (0.1.0 to 0.1.1) |
| `feat` | `feat(media): DASH subtitles` | minor (0.1.0 to 0.2.0) |
| `!` after the type, or `BREAKING CHANGE:` in the body | `feat(ipc)!: new message format` | major (1.2.3 to 2.0.0; on 0.x the minor is bumped) |

- Format: `type(optional scope): description`. Types: `feat`, `fix`, `perf`, `refactor`,
  `docs`, `style`, `test`, `build`, `ci`, `chore`, `revert`.
- Suggested scopes: `core`, `cli`, `storage`, `media`, `ipc`, `host`, `app`, `ui`,
  `extension`, `ci`, `docs`.
- With squash merge, the **PR title** becomes the commit and must follow the pattern. The CI
  `lint` job validates the title and the commits.
- To validate locally before committing: `git config core.hooksPath .githooks`.
- To force a specific version, change the `VERSION` file (it applies if it is greater than the
  computed one).

## CI and releases

- CI (`.github/workflows/ci.yml`) runs on pull requests against `main` and after every merge
  into `main` (that run also refreshes the build cache that PRs reuse): commit lint (PRs only),
  `rustfmt`, `clippy`, tests on Ubuntu, Windows and macOS, the extension (check, test, build),
  `cargo-deny`, `cargo-audit`, `shellcheck` and `actionlint`. It publishes nothing.
- Only the merge of a PR into `main` creates a release: `.github/workflows/release.yml` builds
  the Windows installer, the Linux `.deb` and AppImage, the macOS `.dmg` (Apple Silicon and
  Intel), the extension zips for Chromium and Firefox and `SHA256SUMS.txt`, then creates the
  `vX.Y.Z` tag and the GitHub release. Put `[skip release]` in the squash commit message to
  merge without publishing.

## Code rules

- File integrity comes before speed. Never overwrite an existing user file.
- Treat URLs, headers, file names and messages from the extension as untrusted input.
- Never write cookies, passwords or tokens to logs; error messages must not expose URLs.
- Do not forward credentials or custom headers to another origin on redirects.
- Keep the code cross-platform: isolate OS-specific code with `cfg` and implement Windows,
  Linux and macOS. `unsafe` is forbidden in the workspace.
- No support for bypassing DRM.
- Only use code, icons and text that you wrote or that come with a compatible license.

More details are in [AGENTS.md](AGENTS.md), [ARCHITECTURE.md](ARCHITECTURE.md) and
[GOVERNANCE.md](GOVERNANCE.md).

Follow the [Code of Conduct](CODE_OF_CONDUCT.md). By contributing, you agree that your
contributions are licensed under the [Apache License 2.0](LICENSE).
