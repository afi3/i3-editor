# Packaging

Local packaging sources for i3-editor. The Homebrew tap is published. The
`i3-editor` Snap name is registered and revisions are uploaded; the Store still
holds them as `NEEDS REVIEW` until classic confinement is approved.

## Snap

- Manifest: `snap/snapcraft.yaml` (core24, classic confinement).
- Icon: `assets/icon/i3-editor-256.png`, from `assets/icon/i3-editor.svg`.
- CI: `.github/workflows/snap.yml` builds amd64/arm64, smoke-tests the install,
  and publishes on `v*` tags or a manual run with `publish = true`.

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
   A later `v*` tag publishes automatically.
4. After the first revision, request **classic** review in the Store dashboard.
   `snapcraft.yaml` explains why classic is required (host shell, git, language
   servers, and MCP child processes). Until it is approved, installation uses
   `sudo snap install i3-editor --classic`.

### Classic confinement request

The Store asks for a topic in the
[classic-confinement category](https://forum.snapcraft.io/c/store-requests/classic-confinement/26).
The forum account needs approval first. Use the supported categories from the
[guidelines](https://snapcraft.io/docs/reference/administration/reviewing-classic-confinement-snaps):
IDEs, AI agents running user-directed code, and shells/terminal multiplexers.
Do not lead with "host git/LSP are required"; host-only tooling is an
unsupported justification.

Template:

```markdown
- name: i3-editor
- description: Keyboard-first terminal text editor with tiling panes,
  workspaces, LSP, Git, an integrated shell, Lua plugins, and an AI harness.
- snapcraft: https://github.com/afi3/i3-editor/blob/main/snap/snapcraft.yaml
- upstream: https://github.com/afi3/i3-editor
- upstream-relation: I am the upstream author and publisher.
- supported-category: IDEs; AI agent/assistant that runs arbitrary
  user-directed code; terminal emulators, multiplexers and shells
  (integrated shell pane)
- reasoning: |
  i3-editor is an IDE-like terminal editor. Its integrated shell pane runs
  arbitrary commands chosen by the user, and its AI harness executes
  user-directed tools and MCP servers. The editor also opens workspace roots
  chosen at runtime and invokes the user's compiler/LSP toolchain. These
  programs and paths are not known at build time, so they cannot be enumerated
  or staged. There are no daemons, services, root operations, or privileged
  helpers; every command and file access is user-initiated.

[x] I understand that strict confinement is generally preferred over classic.
[x] I've tried the existing interfaces to make the snap work under strict
    confinement (home, removable-media, system-files, personal-files); they
    cannot cover arbitrary command execution or arbitrary workspace roots.
```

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
