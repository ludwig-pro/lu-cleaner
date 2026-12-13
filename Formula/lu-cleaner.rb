class LuCleaner < Formula
  desc "Inspect and clean developer disk usage on macOS"
  homepage "https://ludwig-pro.github.io/lu-cleaner/"
  url "https://github.com/ludwig-pro/lu-cleaner/releases/download/v0.7.2/lu-cleaner_macOS_universal.tar.gz"
  version "0.7.2"
  sha256 "5f829f691561921f2fe47f1f252914be00bf862d1b4f84c3b1fd902edcca78a0"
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
