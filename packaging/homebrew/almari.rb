class Almari < Formula
  desc "Inspect and safely uninstall applications from every Linux package source"
  homepage "https://github.com/Snehishere/Almari"
  url "https://github.com/Snehishere/Almari/archive/refs/tags/v0.3.0.tar.gz"
  sha256 "384f1b448f094ec9e9f5a2dd1bb2a7d09fba597e0bd641cde5769ee62c60b1fe"
  license "MIT"
  head "https://github.com/Snehishere/Almari.git", branch: "main"

  depends_on :linux
  depends_on "pkg-config" => :build
  depends_on "rust" => :build
  depends_on "gtk4"
  depends_on "libadwaita"

  def install
    # NOTE: Homebrew builds are offline. Run `cargo vendor` and add the
    # vendored crates (or the generated resource blocks) before submitting
    # this formula upstream.
    system "cargo", "build", "--release", "--locked", "--workspace"
    bin.install "target/release/almari",
                "target/release/almari-tui",
                "target/release/almari-gui"
    (share/"applications").install "packaging/almari.desktop"
    (share/"metainfo").install "packaging/io.github.almari.Almari.metainfo.xml"
    (share/"icons/hicolor/scalable/apps").install "packaging/almari.svg"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/almari --version")
  end
end
