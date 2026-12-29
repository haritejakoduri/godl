# godl for iPhone

A window on godl's own web page, with godl itself running in the app, as the Android app is. It needs iOS 16 or later, and works on an iPad too.

## Building it

On a Mac with Xcode and Rust:

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
ios/build.sh              # dist/godl-<version>-ios.ipa, not signed
ios/build.sh simulator    # target/ios/simulator/godl.app
ios/test.sh               # tries that one in a simulator; pictures and logs are in dist/ios-test
```

There's no Xcode project: `build.sh` builds the Rust library, then the Swift files in `App/` around it. `godl.h` is what the two have in common. On GitHub, `.github/workflows/ios.yml` does all three.

## Putting it on your own iPhone

With a free Apple account, by way of a program on a computer that signs the `.ipa` for you, such as [Sideloadly](https://sideloadly.io) or [AltStore](https://altstore.io):

1. Connect the iPhone to the computer, open the `.ipa` in that program and sign in with your Apple account.
2. On the iPhone, turn on Settings → Privacy & Security → Developer Mode. It restarts for that. The switch may only be there once the app is installed.
3. Trust yourself under Settings → General → VPN & Device Management.

Apple's [limits for a free account](https://developer.apple.com/support/compare-memberships): the app opens for 7 days, then it has to be signed and installed again, and there can be 3 such apps on an iPhone. Install it over the old one: deleting the app deletes its downloads with it.

## What's different from Android

- iOS stops an app soon after it's left, unless it plays something. Downloads then go on when godl is opened again, and a message says so. From iOS 26 on, godl asks iOS to let them go on; whether it does is up to iOS.
- Links are shared with godl by an address: `godl:` followed by the link opens the app with it filled in. The Shortcuts app can open such an address. `magnet:` links and `.torrent` files open in godl directly.
- Downloads are in the Files app, under On My iPhone → godl. They aren't backed up to iCloud.

## Not checked yet

In a simulator with iOS 26.5 the app starts, shows its page by day and by night, downloads a file into its folder, and is still there after it was left for a while: that's what `test.sh` looks at. The keyboard and swiping back aren't in it.

None of this has been tried on a real iPhone: the signing and installing (the steps above are from those programs' guides and Apple's pages), sound that goes on with the screen off, the lock screen's buttons, the small window, AirPlay, old videos that godl decodes itself (AVI, WMV and the like), the going on from iOS 26 on (it may be refused if the signing program changes the app's identifier), and Shortcuts.
