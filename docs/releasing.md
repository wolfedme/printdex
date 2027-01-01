# Releasing Printdex

One run, one click. Releases come straight from `dev`; there is no release
branch to look after and `main` is not used any more.

## A normal release

1. **Run it.** Actions › **release** › Run workflow, branch `dev`. It picks
   the version, writes the changelog, runs every check, builds and signs the
   installers for all three platforms and leaves a **draft** release. This
   takes about half an hour.
2. **Publish it.** Open the draft from the run's summary (or Releases), read
   the notes, try an installer if you like, and click **Publish release**.

Publishing creates the tag, offers the update to installed apps and brings
the version bump and changelog into `dev` through a pull request that merges
itself. Publish as a normal release: the updater only offers pre-releases to
people who opted in.

Nothing is final before you publish. To take in another fix, merge it into
`dev` and run **release** again; the new draft replaces the old one. To call
a release off, delete the draft.

If there is nothing to release (only `docs`, `ci`, `chore`, `refactor`,
`test` or `style` commits since the last one), the run says so and stops.

## Which version comes out

From the [Conventional Commits](https://www.conventionalcommits.org/) since
the last tag, while we're on 0.x:

| Commits since last tag | Next version |
| --- | --- |
| none yet (first release) | `v0.1.0` |
| any `feat` | minor: `0.1.0` → `0.2.0` |
| only `fix`, `perf`, `build` | patch: `0.1.0` → `0.1.1` |

Breaking changes don't jump to 1.0 automatically. Rules live in `cliff.toml`.

## A hotfix

Only needed when `dev` already has things that shouldn't ship yet.

1. Branch `hotfix/<name>` from the last release tag (`vX.Y.Z`), commit the
   fix, push.
2. Run **release** on that branch and publish the draft, as above. The fix
   comes into `dev` the same way.

## When something goes wrong

- **A check or build fails for no good reason** (a runner never arrived, a
  noisy benchmark): open the run and click **Re-run failed jobs**. It
  carries on from there, up to the draft.
- **It fails for a good reason**: fix it on `dev` and run **release** again.
- **"vX.Y.Z is already released, but this branch doesn't have it"**: the
  pull request "Bring vX.Y.Z into dev" is still open. Merge it, then run
  again.
- **release published fails**: that pull request has a conflict, usually
  after a hotfix. Resolve it and merge with **Create a merge commit** (not
  squash, or `dev` doesn't get the tag in its history).

## Trying a change to the release files

A pull request that touches them, or a run on any other branch, is a dry
run: the same version bump and builds, nothing signed, pushed or released.

## Setup (done once)

Settings › Actions › General › **Allow GitHub Actions to create and approve
pull requests** must be on.

The release build signs every file and fails without a key.

1. On your own computer, install `minisign` and run `scripts/release-keys.sh`.
   It asks for a password.
2. Add two repository secrets (Settings › Secrets and variables › Actions):
   - `MINISIGN_KEY`: the whole content of the secret key file it prints
   - `MINISIGN_PASSWORD`: the password you typed
3. Commit `packaging/minisign.pub` (the script writes it) through a PR into
   `dev`. The app has this key built in and refuses updates not signed by it.
4. Keep the secret key file in a password manager, then delete it from disk.
   Losing it means every user has to reinstall once.

## The pieces

- `.github/workflows/release.yml`: the run above. It calls `ci.yml` and
  `deny.yml` for the checks.
- `scripts/release-prepare.sh`: version bump and changelog
- `.github/workflows/release-published.yml`: brings a published release
  into `dev`
- `cliff.toml`: changelog format and version rules
- `CHANGELOG.md`: written by the release run, don't edit by hand
