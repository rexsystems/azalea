cask "azalea" do
  version "0.5.0+20"

  on_arm do
    url "https://github.com/rexsystems/azalea/releases/download/v0.5.0-build.20/Azalea_0.5.0%2B20_aarch64.dmg"
    sha256 "4cfb5cd4efdf2da94e63a2bdf09041203f8f666497ed3b8dfefa84109eada456"
  end
  on_intel do
    url "https://github.com/rexsystems/azalea/releases/download/v0.5.0-build.20/Azalea_0.5.0%2B20_x86_64.dmg"
    sha256 "33eb1c85b10517467996a4eaba0af60d0504a553ce53733b5c3a9dfc8275fe5e"
  end

  name "Azalea"
  desc "SSH client with split terminals, file manager, containers and encrypted sync"
  homepage "https://azalea.rexsystems.me"

  auto_updates true
  depends_on macos: :big_sur

  app "Azalea.app"

  zap trash: "~/Library/Application Support/me.rexsystems.azalea.desktop"

  caveats <<~EOS
    Azalea is not notarized by Apple. If macOS blocks the first start, open
    System Settings, Privacy & Security, and click Open Anyway.
  EOS
end
