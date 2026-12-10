cask "foliokey" do
  version "0.4.0"
  sha256 "72169b97fd8b4acb070be52c7414f2dfb1a7b1e296de6672f6247ba878d90996"

  url "https://github.com/no-vici/foliokey/releases/download/v#{version}/foliokey-#{version}-macos-universal.dmg"
  name "foliokey"
  desc "Keyboard-first PDF reader that remembers where you were"
  homepage "https://github.com/no-vici/foliokey"

  app "foliokey.app"

  zap trash: [
    "~/Library/Application Support/foliokey",
    "~/Library/Preferences/com.github.no-vici.foliokey.plist",
  ]
end
