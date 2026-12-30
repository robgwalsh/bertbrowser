---
name: release
description: Ship a new BertBrowser version — pre-flight checks, tag, watch CI, verify assets, write release notes, confirm the winget PR. Use when asked to release, ship, cut, or publish a version.
---

# Releasing BertBrowser

**The tag is the release.** No file carries a version; CI derives it from the tag, builds, packs
with Velopack (`vpk pack --packId BertBrowser --packDir out/release/app`), publishes the GitHub
Release, and opens the winget PR. The app is the native one; the C# app is a frozen reference in a separate repo and is
never built or shipped. The first native release is `v2.0.0`. Full detail lives in
[docs/build-and-release.md](../../../docs/build-and-release.md) — this is the procedure to follow.

Nothing here is reversible once the tag is pushed except by deleting the release, so do the
pre-flight first and do not skip it.

**This is the release channel only.** There is a second one — `unstable`, published by
`.github/workflows/unstable.yml` on every push to `main` as a rolling pre-release tagged `unstable`.
Ignore it here: it has its own tag, channel and feed file, so cutting a release neither disturbs it
nor is disturbed by it, and every filter below (`--workflow=release.yml`, the six-asset check, the
`vX.Y.Z` tag) refers to the release channel. Two things follow: `gh release list` will show an
`unstable` pre-release that is not yours to touch, and a **draft** release — not a pre-release — is
now the way to stage something privately.

## 1. Pre-flight

```powershell
git fetch origin
git status -sb                      # clean tree, main in sync with origin/main
git rev-parse HEAD origin/main      # must match — the tag builds what's on the branch
cargo test --workspace --release   # PowerShell, not the Bash tool (Deny ACEs)
git tag --sort=-v:refname | head -3 # the last version, to pick the next one
```

A red test fails the release *after* the tag exists, which is the annoying case. CI no longer runs the
harness scripts (too slow), so run them yourself on the release build:
`pwsh toolsun-harness-scripts.ps1` (or `-Only smoke,...` for the ones near what changed; see the `verify` skill).
`main` is now built and tested on every push too, so
`gh run list --workflow=unstable.yml --branch main --limit 1` says whether the commit you are about
to tag is already green — check it, but run the suite locally anyway if that run hasn't finished.

If the UI changed since the last release, offer to refresh the README's pictures (the `showcase` skill) before tagging.

Pick the version with semver as a user reads it: features → minor, fixes only → patch.

## 2. Tag and push

```powershell
git tag vX.Y.Z
git push origin vX.Y.Z
```

Do not ask the user to confirm the version again if they named it; do ask if they said only
"release" and the right bump is ambiguous from the diff.

## 3. Watch CI

```powershell
gh run list --workflow=release.yml --limit 3     # grab the run id for the new tag
gh run watch <id> --exit-status --interval 15
```

Run the watch in the background and write the release notes (step 5) while it builds — the run takes
few minutes and the notes need reading the diff anyway.

## 4. Verify what shipped

```powershell
gh release view vX.Y.Z --json assets -q '.assets[] | "\(.name) \(.size)"'
```

A healthy release has **six** assets: `Setup.exe`, `Portable.zip`, `-full.nupkg`, `-delta.nupkg`,
`releases.win.json`, `RELEASES`. **The delta must be much smaller than the full package** (a small
fraction of it) — same size means `vpk download github` didn't find the previous release and installed
copies will take a full download.

For the first native release (`v2.0.0`) also confirm the cutover itself: an installed 1.x copy takes the
native build as its next update (same pack id `BertBrowser`), its old data lands in
`~\.bertbrowser\legacy-<yyyymmdd>\`, the old index helper exits on its self-checks, and the new one
registers its sign-in task. Report any of these that Rob has not checked rather than assuming them.

## 5. Release notes

`vpk upload` publishes an empty body, so notes are always added afterwards:

```powershell
gh release edit vX.Y.Z --notes-file <file>
```

**The commit subjects in this repo are useless for this** — real ones include "some fixes", "not
useful", "security". Read the actual changes:

```powershell
git log --oneline vPREV..vX.Y.Z
git diff --stat vPREV..vX.Y.Z
git show <sha> -- src/app/views src/crates/bb-app   # what the user sees
```

Write from what changed *for a user*, grouped by feature area, not by commit. Code comments in the
diff are usually the best source — this codebase explains *why* a fix was made right where it was
made, and that reasoning is what makes a note worth reading. Match the voice of
[v1.1.0](https://github.com/robgwalsh/bertbrowser/releases/tag/v1.1.0) and
[v1.1.2](https://github.com/robgwalsh/bertbrowser/releases/tag/v1.1.2): a one-line summary of the
release, then the update/install line, then `##` sections, then the compare link
(`https://github.com/robgwalsh/bertbrowser/compare/vPREV...vX.Y.Z`). Keep the notes file in the
scratchpad — it is not a repo artifact.

## 6. winget

The second job opens the PR at `microsoft/winget-pkgs` automatically:

```powershell
gh run view <id> --json jobs -q '.jobs[] | "\(.name) \(.conclusion)"'
```

A failure here never affects the release — assets are published and installed copies update anyway.
Usual cause is the **classic `WINGET_PAT` secret expiring** (that is what killed it on 1.1.2): the
log reads `GITHUB_TOKEN:` with nothing after it and `Error: GitHub token is invalid`, and
`gh secret list` still shows the secret, since an expired token is present but dead. The fix is the
user's to do — a new classic PAT with only `public_repo` from
<https://github.com/settings/tokens/new?scopes=public_repo&description=winget-releaser>, then
`gh secret set WINGET_PAT --repo robgwalsh/bertbrowser` and `gh run rerun <id> --job <winget-job>`.
Report it rather than hand-submitting unless they ask.

The other cause (1.3.0–1.3.2 never reached winget for it): the fork `robgwalsh/winget-pkgs` has
fallen behind, and syncing it brings in upstream workflow files the PAT may not write. The log
reads `while merging N upstream commits` / `refusing to allow a Personal Access Token to create or
update workflow`, or `does not have the correct permissions to execute CreateRef`. Sync it with the
user's own login (which has `workflow`) and rerun — this is part of "do winget", no need to ask:
`gh repo sync robgwalsh/winget-pkgs --source microsoft/winget-pkgs`, then
`gh run rerun <id> --failed`. A PAT that also has the `workflow` scope stops it recurring.

The action builds each manifest from **the newest one already upstream**, so metadata changes have
to be made once by hand upstream and are then inherited. `manifests/` in this repo is a record of
what was submitted, not a source — no need to update it for an automated release.

## If it goes wrong

Nothing published yet — fix, then re-tag the same version:

```powershell
git tag -d vX.Y.Z
git push origin :refs/tags/vX.Y.Z
```

Release already created — delete it too rather than leaving a half-uploaded one for installed apps
to find: `gh release delete vX.Y.Z --cleanup-tag`. For a transient failure, `gh run rerun <id>`.

## Report back

Tell the user: the version, the run result, the asset count and delta size, the notes URL, and the
winget job's outcome. Don't offer to install or launch the app to verify unless they ask.
