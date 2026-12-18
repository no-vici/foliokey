cask "foliokey" do
  version "0.4.0"
  sha256 "2136ef5e4148fb8a54dace4d9e668883f4e1a3fa0090920b6677f77bbfdb7c19"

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
