use super::version;
use serde::Deserialize;
use std::io;

const BASE: &str = "https://github.com/channingkuo/mouse-keyboard/releases";
#[cfg(windows)]
pub(super) const LATEST: &str = "https://github.com/channingkuo/mouse-keyboard/releases/latest";

#[derive(Deserialize)]
pub(super) struct ApiRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<PublishedAsset>,
}

#[derive(Deserialize)]
struct PublishedAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

pub(super) struct Release {
    pub(super) tag_name: String,
    api: Option<ApiRelease>,
}

impl Release {
    fn public_redirect(location: &str) -> io::Result<Self> {
        let tag = location
            .strip_prefix("https://github.com")
            .unwrap_or(location)
            .strip_prefix("/channingkuo/mouse-keyboard/releases/tag/")
            .ok_or_else(|| io::Error::other("Unexpected GitHub release redirect"))?;
        stable_tag(tag)?;
        Ok(Self {
            tag_name: tag.to_owned(),
            api: None,
        })
    }

    pub(super) fn notes(&self) -> &str {
        self.api
            .as_ref()
            .and_then(|api| api.body.as_deref())
            .unwrap_or_default()
    }

    pub(super) fn url(&self, name: &str, size: Option<u64>) -> io::Result<String> {
        let expected = format!("{BASE}/download/{}/{name}", self.tag_name);
        // Without API metadata, the signed manifest supplies the installer name and size.
        if let Some(api) = &self.api {
            let mut matches = api.assets.iter().filter(|asset| asset.name == name);
            let item = matches
                .next()
                .ok_or_else(|| io::Error::other(format!("Missing {name}")))?;
            if item.browser_download_url != expected
                || size.is_some_and(|size| size != item.size)
                || matches.next().is_some()
            {
                return Err(io::Error::other("Unexpected release asset"));
            }
        }
        Ok(expected)
    }
}

fn stable_tag(tag: &str) -> io::Result<()> {
    let candidate = version(tag)?;
    if tag
        != format!(
            "v{}.{}.{}",
            candidate.major, candidate.minor, candidate.patch
        )
    {
        return Err(io::Error::other("No valid stable release"));
    }
    Ok(())
}

pub(super) fn discover(
    api: impl FnOnce() -> io::Result<ApiRelease>,
    public_location: impl FnOnce() -> io::Result<String>,
) -> io::Result<Release> {
    match api() {
        Ok(api) => {
            if api.draft || api.prerelease {
                return Err(io::Error::other("No valid stable release"));
            }
            stable_tag(&api.tag_name)?;
            Ok(Release {
                tag_name: api.tag_name.clone(),
                api: Some(api),
            })
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::PermissionDenied
            ) =>
        {
            public_location()
                .and_then(|location| Release::public_redirect(&location))
                .map_err(|fallback| {
                    if fallback.kind() == io::ErrorKind::Interrupted {
                        fallback
                    } else {
                        io::Error::other(format!(
                            "GitHub API release check: {error}\nPublic release check: {fallback}"
                        ))
                    }
                })
        }
        Err(error) => Err(io::Error::other(format!(
            "GitHub API release check: {error}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_and_rate_limit_use_the_public_release() {
        for kind in [io::ErrorKind::TimedOut, io::ErrorKind::PermissionDenied] {
            let release =
                discover(|| Err(kind.into()), || Ok(format!("{BASE}/tag/v0.5.6"))).unwrap();
            assert_eq!(release.tag_name, "v0.5.6");
            assert_eq!(release.notes(), "");
            assert_eq!(
                release.url("update-manifest.json", None).unwrap(),
                format!("{BASE}/download/v0.5.6/update-manifest.json")
            );
        }
    }

    #[test]
    fn public_redirect_requires_the_repository_and_a_canonical_stable_tag() {
        assert!(
            Release::public_redirect("/channingkuo/mouse-keyboard/releases/tag/v0.5.6").is_ok()
        );
        for location in [
            "//github.com/channingkuo/mouse-keyboard/releases/tag/v0.5.6",
            "https://other.example/channingkuo/mouse-keyboard/releases/tag/v0.5.6",
            "https://github.com/other/mouse-keyboard/releases/tag/v0.5.6",
            "/channingkuo/mouse-keyboard/releases/tag/v0.5.6-rc.1",
            "/channingkuo/mouse-keyboard/releases/tag/v0.5.6?download=1",
            "/channingkuo/mouse-keyboard/releases/tag/0.5.6",
        ] {
            assert!(Release::public_redirect(location).is_err(), "{location}");
        }
    }

    #[test]
    fn api_release_retains_notes_and_asset_validation() {
        let release = discover(
            || {
                Ok(ApiRelease {
                    tag_name: "v0.5.6".to_owned(),
                    draft: false,
                    prerelease: false,
                    body: Some("Release notes".to_owned()),
                    assets: vec![PublishedAsset {
                        name: "update-manifest.json.sig".to_owned(),
                        size: 64,
                        browser_download_url: format!(
                            "{BASE}/download/v0.5.6/update-manifest.json.sig"
                        ),
                    }],
                })
            },
            || panic!("a successful API request must not use the public page"),
        )
        .unwrap();
        assert_eq!(release.notes(), "Release notes");
        assert!(release.url("update-manifest.json.sig", Some(64)).is_ok());
        assert!(release.url("update-manifest.json.sig", Some(128)).is_err());
        assert!(release.url("missing", None).is_err());
    }
}
