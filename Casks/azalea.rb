cask "azalea" do
  version "0.4.0+3"

  on_arm do
    url "https://github.com/rexsystems/azalea/releases/download/v0.4.0-build.3/Azalea_0.4.0%2B3_aarch64.dmg"
    sha256 "7a45be5a07ec47318066ee5a722b2a5894edb9806d711c30b7a2bbcd2e91e348"
  end
  on_intel do
    url "https://github.com/rexsystems/azalea/releases/download/v0.4.0-build.3/Azalea_0.4.0%2B3_x86_64.dmg"
    sha256 "a7629811382590f005ba17bc2282b973ba22a02b62c1910153d7d0765bf72a65"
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
