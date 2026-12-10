# Governance

- Development, plans and decisions happen in the open: GitHub issues, discussions and pull
  requests.
- **Maintainers** review and merge. Contributors with a consistent track record become
  maintainers by consensus of the current ones.
- Decisions seek lazy consensus (72 hours without objection). Without consensus, a simple vote
  among maintainers decides.
- Changes to the messages exchanged between the extension, the native host and the app, or to
  the on-disk formats (database, partial files, exported settings), need approval from at
  least two maintainers while there is more than one.
- `main` is protected: every change goes in through a pull request approved by a code owner
  (`.github/CODEOWNERS`) with green CI. The merge is always done by a human.
- No company or person owns the project. Code under the Apache License 2.0, no CLA.
