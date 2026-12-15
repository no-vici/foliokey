cask "foliokey" do
  version "0.4.0"
  sha256 "65e16d0b55c5445e292b9951060100d263a442bcfd5dcdec9a020ef52dd40e05"

  url "https://github.com/no-vici/foliokey/releases/download/v#{version}/foliokey-#{version}-macos-universal.dmg"
  name "foliokey"
  desc "Keyboard-first PDF reader that remembers where you were"
  homepage "https://github.com/no-vici/foliokey"

  app "foliokey.app"
  binary "#{appdir}/foliokey.app/Contents/MacOS/foliokey"

  zap trash: [
    "~/Library/Application Support/foliokey",
    "~/Library/Preferences/com.github.no-vici.foliokey.plist",
  ]
end
