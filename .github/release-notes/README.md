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
