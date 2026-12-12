class LuCleaner < Formula
  desc "Inspect and clean developer disk usage on macOS"
  homepage "https://ludwig-pro.github.io/lu-cleaner/"
  url "https://github.com/ludwig-pro/lu-cleaner/releases/download/v0.6.0/lu-cleaner_macOS_universal.tar.gz"
  version "0.6.0"
  sha256 "d37551c1d6da3e20b72e9ac3f5a9fcdb5d3f1fb68f5e8570fc74ab058b7f4fb5"
  license "MIT"
  revision 1

  depends_on macos: :monterey

  def install
    bin.install "lu-cleaner"
  end

  test do
    assert_match "lu-cleaner #{version} (Rust", shell_output("#{bin}/lu-cleaner version")
    assert_match "homebrew", shell_output("#{bin}/lu-cleaner update --status")
  end
end
