# Release notes

Before merging a version into `release`, add a Markdown file named `v<VERSION>.md` in this directory. Use the workspace version from the root `Cargo.toml` and review all changes since the previous published release.

Use this structure for the file. Omit sections that have no entries.

```markdown
## Release Highlights

### Features

- Describe the behavior users can now use and give the relevant steps or platform.

### Fixes

- Describe the symptom, the affected platform, and what works after the fix.

### Upgrade Notes

- Document any compatibility changes or steps users need to take.

## Additional Credits

- Credit @username for direct commits, testing, or reports. Link the relevant
  commit or issue when available.
```

Link relevant pull requests and issues, and include any contributors missing from the generated PR list. GitHub appends the PR changes and their authors under **What's Changed**, **New Contributors** when applicable, and the **Full Changelog** comparison, as in [v0.3.3](https://github.com/channingkuo/mouse-keyboard/releases/tag/v0.3.3).

## Signing in-app updates

Issue #16 uses a single project Ed25519 key for macOS and Windows. Set the repository Actions variable `MKB_UPDATE_PUBLIC_KEY` to the 32-byte raw public key as 64 lowercase hexadecimal characters. Set the Actions secret `MKB_UPDATE_PRIVATE_KEY` to the corresponding Ed25519 PKCS#8 PEM. Generate and back up the key offline, and keep the private key in the protected release workflow. For example, OpenSSL can generate it with `openssl genpkey -algorithm ED25519 -out update-private.pem`. Export the public key in DER with `openssl pkey -in update-private.pem -pubout -outform DER`, then hex-encode the last 32 bytes. Maintain continuity for clients that already trust this key.

After packaging, the release workflow signs the original bytes of `update-manifest.json` and publishes the detached raw 64-byte signature as `update-manifest.json.sig`. The manifest records the tag, platform, architecture, exact asset name, byte count and SHA-256. The workflow verifies that the signing key matches the embedded public key. Install the first updater-enabled version using the platform installer, then use a subsequent release to test updating in place.
