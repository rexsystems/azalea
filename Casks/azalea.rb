cask "azalea" do
  version "0.5.0+6"

  on_arm do
    url "https://github.com/rexsystems/azalea/releases/download/v0.5.0-build.6/Azalea_0.5.0%2B6_aarch64.dmg"
    sha256 "ecf81101c7685118fc0ddda660b8e54fa1de598eff34513cd58cd8c28882bda6"
  end
  on_intel do
    url "https://github.com/rexsystems/azalea/releases/download/v0.5.0-build.6/Azalea_0.5.0%2B6_x86_64.dmg"
    sha256 "926010325a8a0571331383f8bc1eacbd8f3adb3596e36355c7e8cfa88fbfbedb"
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
