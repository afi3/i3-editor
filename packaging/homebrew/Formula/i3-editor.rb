class I3Editor < Formula
  desc "Keyboard-first terminal text editor"
  homepage "https://github.com/afi3/i3-editor"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.10/i3-editor-aarch64-apple-darwin.tar.gz"
      sha256 "db2c9f93cfd30212a6a940bb92d63f8966f5f0a785d56916a2805d1d53160fdd"
    end

    on_intel do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.10/i3-editor-x86_64-apple-darwin.tar.gz"
      sha256 "ac2c1eff58c36c101f4875bbd5db3b0efd5fb6f781f532e545697db5d7ec6b3b"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.10/i3-editor-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "b7c373bdb1c2a5ceadb0092d9cc1d49fe3f0af984b32bd5e243813326670971f"
    end

    on_intel do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.10/i3-editor-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "817c0ad678e7cda89778ba3eef811ba2c207d1582c10303ddc56df4be71da33f"
    end
  end

  def install
    bin.install "i3-editor"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/i3-editor --version")
  end
end
