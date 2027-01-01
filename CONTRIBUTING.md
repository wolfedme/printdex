# Contributing to Printdex

Thanks for your interest in Printdex!

**Issues, bug reports and ideas are very welcome.** Open an issue on GitHub
and describe what you saw, what you expected, and (for bugs) your operating
system and how your model library is stored (local disk, USB drive, NAS).

**Pull requests from outside contributors are not being accepted yet** (they are closed automatically). This
keeps the licensing of the project flexible while it is young. This may
change later; when it does, this file will say how to contribute code.

Security problems: please report them privately, see [SECURITY.md](SECURITY.md).

## Maintainer notes

### Database

Queries are checked at compile time by sqlx against metadata committed in
`.sqlx/`, so a normal build needs no database (`SQLX_OFFLINE=true` in CI).
After adding or changing a query or a migration, regenerate the metadata:

```sh
cargo install sqlx-cli --no-default-features --features sqlite --locked
export DATABASE_URL=sqlite://$PWD/target/dev.db
sqlx database create
sqlx migrate run --source crates/printdex-core/migrations
cargo sqlx prepare --workspace
```

### Tests

printdex-core's integration tests build as one binary: add a new file under
`crates/printdex-core/tests/it/` and a `mod` line in `tests/it/main.rs`
rather than a new top-level file in `tests/`. Each top-level file links the
whole engine (rustic, OpenDAL, sqlx) again, which costs CI time and disk.

If a backup test is slow, check whether the crate doing the work is in the
`[profile.dev.package]` list in `Cargo.toml`: unoptimised crypto and
compression run several times slower.

### Branches and releases

Step-by-step guide: [docs/releasing.md](docs/releasing.md).

- `dev` is the default branch. Every PR goes into `dev`; CI runs on the PR
  and again on the push to `dev`, which also saves the build cache every PR
  starts from.
- A release is one run of the **release** workflow on `dev` (version,
  changelog, checks, builds, signing) and one click on Publish. Publishing
  tags the release and brings the version bump back into `dev`.
- Hotfix: branch `hotfix/<name>` from the last release tag and run
  **release** on it.
- Commit messages follow Conventional Commits (`feat(app): …`,
  `fix(core): …`); `docs`, `ci`, `chore`, `refactor`, `test` and `style`
  commits stay out of the changelog.
