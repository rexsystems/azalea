cask "azalea" do
  version "0.5.0+16"

  on_arm do
    url "https://github.com/rexsystems/azalea/releases/download/v0.5.0-build.16/Azalea_0.5.0%2B16_aarch64.dmg"
    sha256 "c5876215d0aa40ee8aced1a20d7a37aa6f46dca7a54871172d226098533836bf"
  end
  on_intel do
    url "https://github.com/rexsystems/azalea/releases/download/v0.5.0-build.16/Azalea_0.5.0%2B16_x86_64.dmg"
    sha256 "1035eb98f7acbbeb26c394f966a74aa746e9347a356237997d94c34be02d1aa2"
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
