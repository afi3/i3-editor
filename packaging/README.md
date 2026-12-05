# Packaging

Local packaging sources for i3-editor. The Homebrew tap is published; Snap is
pending Store registration and classic review.

## Snap

- Manifest: `snap/snapcraft.yaml` (core24, classic confinement).
- Icon: `assets/icon/i3-editor-256.png`, from `assets/icon/i3-editor.svg`.
- CI: `.github/workflows/snap.yml` builds amd64/arm64, smoke-tests the install,
  and publishes on `v*` tags or a manual run with `publish = true`.

The name `i3-editor` was free (Store API returned `resource-not-found`), but it
must be claimed by the account that will publish.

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
