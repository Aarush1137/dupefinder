class Dupefinder < Formula
  desc "Find duplicate files fast — keep one copy, trash the rest"
  homepage "https://github.com/Aarush1137/dupefinder"
  url "https://github.com/Aarush1137/dupefinder/archive/refs/tags/v0.4.0.tar.gz"
  license "MIT"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match version.to_s, shell_output("#{bin}/dupefinder --version")
  end
end
