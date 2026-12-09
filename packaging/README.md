# Packaging

Local packaging sources for i3-editor. The Homebrew tap is published. The
`i3-editor` Snap name is registered and revisions are uploaded; the Store still
holds them as `NEEDS REVIEW` because classic confinement review is blocked by
publisher vetting (see below).

## Snap

- Manifest: `snap/snapcraft.yaml` (core24, classic confinement).
- Icon: `assets/icon/i3-editor-256.png`, from `assets/icon/i3-editor.svg`.
- CI: `.github/workflows/snap.yml` builds amd64/arm64 and smoke-tests the
  install on `v*` tags; it uploads to the Store only for a manual run with
  `publish = true`.

The name `i3-editor` is claimed by the publishing account. Workflow run
`47474120301` uploaded the v0.2.8 revisions and reported `(NEEDS REVIEW)
confinement 'classic' not allowed`; the remaining step is the forum request
below, which needs an approved forum account.

Publish once:

1. Log in at https://login.ubuntu.com/ and register `i3-editor` at
   https://dashboard.snapcraft.io/register-snap/. On a Linux shell the
   equivalent is `snapcraft login` then `snapcraft register i3-editor`.
2. Export credentials and store them as the `SNAPCRAFT_STORE_CREDENTIALS`
   repository secret:
   ```sh
   snapcraft export-login --snaps i3-editor --acls package_access,package_push,package_release -
   ```
   Snapcraft is available on macOS with `brew install snapcraft` for login and
   credential export; builds still run in CI.
3. Run the workflow manually with the secret in place:
   ```sh
   gh workflow run snap.yml --ref main -f publish=true
   ```
   A `v*` tag only builds and smoke-tests; Store uploads stay manual.
4. After the first revision, request **classic** review in the Store dashboard.
   `snapcraft.yaml` explains why classic is required (host shell, git, language
   servers, and MCP child processes). Until it is approved, installation uses
   `sudo snap install i3-editor --classic`.

### Classic confinement request

**Held: i3-editor does not meet the publisher vetting criteria required for
classic confinement as of 2026-12.** Do not submit a request yet.

The [classic-confinement category](https://forum.snapcraft.io/c/store-requests/classic-confinement/26)
no longer takes free-form topics. It uses a structured form whose mandatory
`Publisher vetting` field accepts only three answers: `Organization`,
`Well-known project`, or `Trusted group`. Per
[Store-reviews: process and criteria](https://snapcraft.io/docs/reference/administration/process-for-aliases-auto-connections-and-tracks/#publisher-vetting):

- `Organization` requires the verified-accounts process.
- `Well-known project` requires the publisher's connection to a long-standing
  Linux project with a large community, and its minimum exception requirements
  (one year of active development, an existing user base, two active
  maintainers) explicitly do not apply: "Requests for classic confinement are
  not subject to these exceptions."
- `Trusted group` covers Snapcrafters and Ubuntu core-dev.

i3-editor's first commit is 2026-11-17 and the upstream repository has no
external users yet, so none of the three paths is available. Four individual
requests from the weeks before this note (topics 54172, 54358, 54349, 54041) were
each answered with the same reviewer response: classic "is reserved for mature,
well-known applications published by mature, well-known entities".

The form's other fields, for when the criteria are met:

| Field | Content |
| --- | --- |
| Snap name | `i3-editor` |
| Snap description | Keyboard-first terminal text editor with tiling panes, workspaces, LSP, Git, an integrated shell, Lua plugins, and an AI harness. |
| Publisher vetting | Whichever criterion the publishing account then satisfies, with evidence |
| Publisher vetting justification | Link the verified account, trusted-group membership, or upstream-maintainer proof |
| Upstream repository | https://github.com/afi3/i3-editor |
| Technical justification | Integrated shell pane runs arbitrary user-chosen commands; the AI harness executes user-directed tools and MCP servers; workspace roots are chosen at runtime. Supported categories: IDEs, terminal emulators/multiplexers/shells, AI agent running arbitrary user-directed code. Never lead with "host git/LSP are required" — dependent host tooling is an unsupported category. |
| Supporting evidence | AppArmor denials from a strict-mode build attempting the same operations |
| Acknowledgement | Confirm the request does not fall under the unsupported categories |

Until then, distribute outside the Snap Store: Homebrew tap, release binaries,
and the `install.sh` script. Revisit the snap once the project has a year of
history and a user base, and re-check the vetting policy first — it has changed
before. Revisions already uploaded stay `NEEDS REVIEW`; the registered name is
retained either way.

The 2026-12-09 draft took the wording above but was discarded before submission.

Test locally with `snapcraft` inside LXD or Multipass:

```sh
snapcraft pack
sudo snap install --dangerous --classic i3-editor_*.snap
```

## Homebrew

The formula lives in `packaging/homebrew/Formula/i3-editor.rb` and is intended
for a tap named `afi3/homebrew-i3-editor`:

```sh
brew tap afi3/i3-editor
brew install i3-editor
```

Publish the tap once:

1. Create the repository `afi3/homebrew-i3-editor`.
2. Copy `packaging/homebrew/Formula/i3-editor.rb` to `Formula/i3-editor.rb`.
3. Commit and push.

Update after a release:

```sh
scripts/update-homebrew-formula.sh 0.2.8
```

Copy the regenerated formula to the tap and push. The formula installs the
release binary for the current platform.

Homebrew core is not the first target: it requires a source build and a
notability/audit review. A cask is not appropriate because this is a CLI/TUI.
