cask "azalea" do
  version "0.5.0+8"

  on_arm do
    url "https://github.com/rexsystems/azalea/releases/download/v0.5.0-build.8/Azalea_0.5.0%2B8_aarch64.dmg"
    sha256 "74fee4220747ec7411099a7ad2972776dc7ff8495bd27ef225168114d8c6c4f4"
  end
  on_intel do
    url "https://github.com/rexsystems/azalea/releases/download/v0.5.0-build.8/Azalea_0.5.0%2B8_x86_64.dmg"
    sha256 "694ed1a0a3650bec0ccd29bab5a17b561319309469b768d76f6fd11acbe10d23"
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
