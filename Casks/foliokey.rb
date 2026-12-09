cask "foliokey" do
  version "0.4.0"
  sha256 :no_check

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
