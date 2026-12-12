class LuCleaner < Formula
  desc "Inspect and clean developer disk usage on macOS"
  homepage "https://ludwig-pro.github.io/lu-cleaner/"
  url "https://github.com/ludwig-pro/lu-cleaner/releases/download/v0.6.0/lu-cleaner_macOS_universal.tar.gz"
  version "0.6.0"
  sha256 "1efc07af9c7f311da3d71da0c1e873c8347a9ae8e5d2403e4df54d3f80c20571"
  license "MIT"

  depends_on macos: :monterey

  def install
    bin.install "lu-cleaner"
  end

  test do
    assert_match "lu-cleaner #{version} (Rust", shell_output("#{bin}/lu-cleaner version")
    assert_match "homebrew", shell_output("#{bin}/lu-cleaner update --status")
  end
end
