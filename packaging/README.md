# Packaging

Local packaging sources for i3-editor. The Homebrew tap is published; Snap is
pending Store registration and classic review.

## Snap

- Manifest: `snap/snapcraft.yaml` (core24, classic confinement).
- Icon: `assets/icon/i3-editor-256.png`, from `assets/icon/i3-editor.svg`.
- CI: `.github/workflows/snap.yml` builds amd64/arm64 and publishes on `v*` tags.

Publish once:

1. Register `i3-editor` at https://snapcraft.io/register-snap.
2. `snapcraft login` and export credentials:
   ```sh
   snapcraft export-login --snaps i3-editor --acls package_access,package_push,package_release -
   ```
   Store the output as the `SNAPCRAFT_STORE_CREDENTIALS` repository secret.
3. Push a `v*` tag. The workflow uploads to `stable`.
4. Classic confinement needs manual Store review. Until approved, users install
   with `sudo snap install i3-editor --classic` only after the revision is
   released.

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
