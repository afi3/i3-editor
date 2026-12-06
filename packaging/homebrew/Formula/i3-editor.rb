class I3Editor < Formula
  desc "Keyboard-first terminal text editor"
  homepage "https://github.com/afi3/i3-editor"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.8/i3-editor-aarch64-apple-darwin.tar.gz"
      sha256 "c9324977cfaac6479120f7255ebc141f197fd65b25564a80802f7f6224c34b35"
    end

    on_intel do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.8/i3-editor-x86_64-apple-darwin.tar.gz"
      sha256 "1f7bd80abdac8798d976df0d82d3c434566a3735f7b8c12ab4dfb1bbde6d76cb"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.8/i3-editor-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "186a1ff41b1e5cc7c1197f748272833633d84d6e3c8b1382a5160d2bcf9c401e"
    end

    on_intel do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.8/i3-editor-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "2fdc5645f01de775f27b25aa8db997042379026f314eea3e8163d79b6ece94e2"
    end
  end

  def install
    bin.install "i3-editor"
    bin.install_symlink "i3-editor" => "ie"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/i3-editor --version")
    assert_match version.to_s, shell_output("#{bin}/ie --version")
  end
end
