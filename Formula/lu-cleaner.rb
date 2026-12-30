class LuCleaner < Formula
  desc "Inspect and clean developer disk usage on macOS"
  homepage "https://ludwig-pro.github.io/lu-cleaner/"
  url "https://github.com/ludwig-pro/lu-cleaner/releases/download/v0.7.5/lu-cleaner_macOS_universal.tar.gz"
  version "0.7.5"
  sha256 "f3630a916da8d3e4f73db0e5dc217b60ecde358fbb08cf9d91891e4b957c32f2"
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
