class I3Editor < Formula
  desc "Keyboard-first terminal text editor"
  homepage "https://github.com/afi3/i3-editor"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.9/i3-editor-aarch64-apple-darwin.tar.gz"
      sha256 "7bb2c81e9687d8fdfc14ee177d74ee088182509bde41a0634c4c688d146cd04b"
    end

    on_intel do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.9/i3-editor-x86_64-apple-darwin.tar.gz"
      sha256 "33f03b91b32a0b4246b8ceee0ba8d0a0f5cbc59be43872add60b5da0db304b98"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.9/i3-editor-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "8b97f517f3a0f52dfab4242f2c39ac9df5d3e1c81647086693387ee0429da5b4"
    end

    on_intel do
      url "https://github.com/afi3/i3-editor/releases/download/v0.2.9/i3-editor-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "57b8443971ad5c65ed112544de35b6e50b99cea34b5dee544fc799246eff3149"
    end
  end

  def install
    bin.install "i3-editor"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/i3-editor --version")
  end
end
