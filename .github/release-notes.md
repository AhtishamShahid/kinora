
## Which file?

| System | File |
|---|---|
| Windows 10 and 11 | `Kinora_VERSION_x64-setup.exe` |
| macOS 13 or newer, Apple silicon (M1 and later) | `Kinora_VERSION_aarch64.dmg` |
| Ubuntu 24.04, Debian 13 and newer | `Kinora_VERSION_amd64.deb`; on ARM `Kinora_VERSION_arm64.deb` |
| Other Linux | `Kinora_VERSION_amd64.AppImage`; on ARM `Kinora_VERSION_aarch64.AppImage` |

There is no version for Macs with an Intel processor.

## The first start

The app is not signed yet, so your system warns you. Go on only if you got the file from this page.

- **Windows:** at "Windows protected your PC", choose *More info*, then *Run anyway*.
- **macOS:** try to open the app once, then choose *Open Anyway* in System Settings, Privacy & Security.
- **AppImage:** make the file executable first: `chmod +x Kinora_*.AppImage`.

`SHA256SUMS` has the checksums. Licences are in the app's `resources` directory. The fonts are those of
[Ubuntu 24.04](https://packages.ubuntu.com/noble/fonts/), where their sources are.
