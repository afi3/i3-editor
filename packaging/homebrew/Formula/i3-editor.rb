class I3Editor < Formula
  desc "Keyboard-first terminal text editor"
  homepage "https://github.com/afi3/i3-editor"
  version "0.2.7"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.7/i3-editor-aarch64-apple-darwin.tar.gz"
      sha256 "c658b13bbfd282007119a9ceca2e0ffa400e9d8461919be79ade1936d9b70a2a"
    end

    on_intel do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.7/i3-editor-x86_64-apple-darwin.tar.gz"
      sha256 "4dd06b73cc3ffe50694103edf06112f18f1326217722ef8e55d43b26d3c14950"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.7/i3-editor-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "6e759df92d7f7811b840534588de0cdba26478e5b38c5fa36f523e3bac30934f"
    end

    on_intel do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.7/i3-editor-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "ed61faa802c2dbf3d5f30d948a79dce76b5668a92dc36f3617d0075936f9fa42"
    end
  end

  def install
    bin.install "i3-editor"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/i3-editor --version")
  end
end
