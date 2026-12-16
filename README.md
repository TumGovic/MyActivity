# MyActivity

![MyActivity: native Windows status helper](docs/header.svg)

English · [Русский](README.ru.md)

A native Rust Windows helper that changes your Discord status according to play activity, display power and time without input. Phoenix and the passive **MyActivity Game Signal** plugin for Sunbird provide the game signal. No Bun is needed.

## Start here

Use only with an application you control and that is eligible for this integration under the [Discord Social SDK Terms](https://support-dev.discord.com/hc/en-us/articles/30225844245271-Discord-Social-SDK-Terms). This repository does not establish Discord approval for a standalone status helper or permission to distribute a bundled executable publicly.

1. In the [Discord Developer Portal](https://discord.com/developers/applications), open your own eligible application. Under **OAuth2**, turn on **Public Client** and add `http://127.0.0.1/callback` to **Redirects**, as described in the [SDK documentation for Authorize](https://discord.com/developers/docs/social-sdk/classdiscordpp_1_1Client.html).
2. Stop any previous MyActivity helper from its own menu. If it starts with Windows, disable its Startup separately. The Rust edition leaves old settings and shortcuts alone and can reuse the identical Game Signal plugin.
3. Open your built **MyActivity.exe**, choose a language and select **Automatic setup**. English is the default; the language choice is saved locally. Enter your **Application ID**. No shared ID is included, and you never enter a User ID, client secret, password or token.
4. If asked, exit Phoenix completely, including its tray icon, and retry. Reopen Phoenix and, if needed, enable **MyActivity Game Signal** in **Sunbird → Plugins**. Choose whether to start with Windows. Approve access in the official Discord prompt only if you want the helper to change your status. If the Startup shortcut fails after authorization, retry that step without approving again.

**Run once** asks for fresh approval. It does not save access or turn on Startup. **Start helper** uses previously linked access. If that access is revoked or expires and cannot be renewed, choose **Discord account → Relink Discord**. **Stop helper** tries to restore the previous status if MyActivity still controls the current one. Turning off **Windows Startup** does not stop the running helper.

In **Status rules**, the default priority is **display off → no input → game → restore previous status**. Display-off timing comes from Windows power settings. The separate inactivity timer defaults to 15 minutes without keyboard or mouse input. Only activities Phoenix reports as games count, not music. Monitoring pauses during sleep. A local change does not guarantee immediate visibility in Discord.

## Build locally

Requirements: Windows x64, Rust 1.92.0 with Cargo, Visual Studio C++ Build Tools, and the Windows SDK. The lockfile pins Rust dependencies.

If you and your application are eligible, get the official **Windows C++ Discord Social SDK 1.11.25595** ZIP through the Developer Portal, plus **Zig 0.15.2**. From PowerShell in this checkout:

```powershell
.\tools\build.ps1 -SdkZip "C:\path\DiscordSocialSdk-1.11.25595.zip" -Zig "C:\path\zig.exe"
```

The build verifies the pinned SDK hashes and Discord's DLL signature. It writes one **dist\MyActivity.exe** with the SDK runtime and the Sunbird plugin embedded. Neither Zig nor Cargo is needed to run it. `--verify-package` checks the native interfaces locally without signing in to Discord. The SDK ZIP, headers and DLL are not standalone distribution files.

For source-only checks, without the Discord SDK:

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

[MPL-2.0](LICENSE) · [Privacy](PRIVACY.md) · [Third-party notices](THIRD-PARTY-NOTICES.md)
