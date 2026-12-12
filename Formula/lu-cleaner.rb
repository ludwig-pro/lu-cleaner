class LuCleaner < Formula
  desc "Inspect and clean developer disk usage on macOS"
  homepage "https://ludwig-pro.github.io/lu-cleaner/"
  url "https://github.com/ludwig-pro/lu-cleaner/releases/download/v0.7.0/lu-cleaner_macOS_universal.tar.gz"
  version "0.7.0"
  sha256 "8889399cffd1a4074d71c8f3299eee2d102dce10abf1afdbe6d2521a9fe46624"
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
