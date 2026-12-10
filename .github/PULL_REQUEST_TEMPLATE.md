## Summary

<!-- What changes and why. Link the issue, if any. -->

## How it was tested

<!-- Commands run, operating systems, browsers. Say what was not tested. -->

## AI assistance

<!-- If an AI helped with this change, say which one (for example, "Developed with the help of
Claude Opus 5.5") and keep its Co-authored-by line at the end of this description. See AGENTS.md. -->

## Checklist

- [ ] PR title in Conventional Commits (`feat: ...`, `fix(core): ...`)
- [ ] CI (runs automatically on this PR) is green
- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] Extension changes: `bun run check`, `bun run test` and `bun run build` pass in `extension/`
- [ ] Platform-specific code is behind `cfg` and covers Windows, Linux and macOS
- [ ] No cookies, passwords, tokens or full URLs written to logs or error messages
- [ ] Docs updated (`README.md`, `README.pt-BR.md`, `ARCHITECTURE.md`, `AGENTS.md`) when behavior changes
- [ ] Commits made with AI help end with a `Co-authored-by` line naming the AI
