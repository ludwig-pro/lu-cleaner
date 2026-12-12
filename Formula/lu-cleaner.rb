class LuCleaner < Formula
  desc "Inspect and clean developer disk usage on macOS"
  homepage "https://ludwig-pro.github.io/lu-cleaner/"
  url "https://github.com/ludwig-pro/lu-cleaner/releases/download/v0.7.1/lu-cleaner_macOS_universal.tar.gz"
  version "0.7.1"
  sha256 "725eeb1bbdf38335a5f941a480b3e0e02bf1cb4e3b6d4077250ab7fe6abbd58f"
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
